//! The compatibility mode's hooks: the `hooks` block of Claude Code's settings files, translated
//! into Codex hooks for one session (specs/DREAMFERENCE_RAGON_CLAUDE.md §9.5, §8.4).
//!
//! Codex's hook engine already has Claude Code's core events, its exit codes and its decision
//! fields. It also knows `Bash`, `Edit`, `Write` and `Agent` as matcher names, and names MCP tools
//! `mcp__<server>__<tool>`. What differs is small:
//!
//! - **Where the hooks live.** They are read from the managed file, `~/.claude/settings.json`,
//!   `.claude/settings.json` and `.claude/settings.local.json`, all of them merged, and never
//!   written. They are given to the session on the command line (`-c hooks={…}`) together with the
//!   memory hook (compat_memory.rs). Nothing goes into `config.toml`.
//! - **Trust.** The user's own hooks and the managed ones are trusted with an entry beside them.
//!   A repository's hooks are offered only once the folder is trusted, and then go through
//!   Codex's own review (`/hooks`), by hash, so a changed command must be approved again. Codex
//!   keeps that approval in `config.toml` under the hook's session-flags key.
//! - **Matchers.** Claude Code reads a matcher of letters, digits, `_`, `-`, spaces, `,` and `|` as
//!   a list of exact names; Codex's exact class has no `-`, space or `,`. Such a matcher becomes a
//!   `|` list, or an anchored expression when a name holds a `-`. `MultiEdit` becomes `Edit`.
//!   An expression that is not valid for Codex's regex engine is skipped and reported.
//! - **Input and output.** Each command runs through `ragon compat hook-shim`, which gives it the
//!   input Claude Code documents (`apply_patch` as `Write` or `Edit` with `file_path`, `content`,
//!   `old_string`, `new_string`) and `CLAUDE_PROJECT_DIR`. It returns the output with the decisions
//!   Codex does not accept taken out: a plain `allow`, `ask` and `defer` become "no decision", so
//!   Codex's own approval applies.
//! - **Events** Codex lacks (`Notification`, `PostToolUseFailure`, `InstructionsLoaded`, …) are
//!   skipped and listed by `ragon compat doctor`. `disableAllHooks: true` turns them off, except the
//!   mode's memory hook, which is Ragon's. In the user's file, or in a trusted repository's, it leaves
//!   the managed hooks on; an untrusted repository's is not read.

use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;
use serde_json::json;

/// Claude Code's events that Codex has, under the same name.
pub const EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PermissionRequest",
    "PostToolUse",
    "PreCompact",
    "PostCompact",
    "SubagentStart",
    "SubagentStop",
    "Stop",
    "SessionEnd",
];

/// The managed settings file on Linux.
pub const MANAGED_SETTINGS: &str = "/etc/claude-code/managed-settings.json";

/// Codex's timeout for a command hook when none is given, in seconds; Claude Code's is 60.
const DEFAULT_TIMEOUT_S: i64 = 60;

/// Where a settings file came from, which decides whether its hooks are trusted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Managed,
    User,
    Project,
}

/// One command hook, translated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handler {
    pub command: String,
    pub timeout: i64,
    pub status_message: Option<String>,
}

/// One matcher group for one event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub event: String,
    pub matcher: Option<String>,
    pub handlers: Vec<Handler>,
    /// Whether the launcher writes its trust entry (the user's own hooks, the managed ones, the
    /// mode's memory hook); a repository's are left to Codex's review.
    pub trusted: bool,
    /// Codex's `additionalContextLimit` for the handlers, when not Codex's default.
    pub context_limit: Option<i64>,
}

/// The hooks for a session, and what was left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub groups: Vec<Group>,
    pub notes: Vec<String>,
}

/// The settings files, in the order their hooks are added (all of them merge).
pub fn settings_files(project_root: &Path, home: Option<&Path>, managed: &Path) -> Vec<(PathBuf, Origin)> {
    let mut files = vec![(managed.to_path_buf(), Origin::Managed)];
    if let Some(home) = home {
        files.push((home.join(".claude").join("settings.json"), Origin::User));
    }
    files.push((project_root.join(".claude").join("settings.json"), Origin::Project));
    files.push((project_root.join(".claude").join("settings.local.json"), Origin::Project));
    files
}

/// A Claude Code matcher as Codex reads it, or Err when Codex cannot use it.
pub fn translate_matcher(matcher: Option<&str>) -> Result<Option<String>, String> {
    let Some(matcher) = matcher.map(str::trim) else { return Ok(None) };
    if matcher.is_empty() || matcher == "*" {
        return Ok(None);
    }
    let exact = matcher.chars().all(|c| c.is_ascii_alphanumeric() || "_- ,|".contains(c));
    if exact {
        let mut names: Vec<String> = matcher
            .split(['|', ','])
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| if name == "MultiEdit" { "Edit".to_string() } else { name.to_string() })
            .collect();
        let mut seen = std::collections::HashSet::new();
        names.retain(|name| seen.insert(name.clone()));
        if names.iter().all(|name| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
            return Ok(Some(names.join("|")));
        }
        let escaped: Vec<String> = names.iter().map(|name| regex_lite_escape(name)).collect();
        return Ok(Some(format!("^(?:{})$", escaped.join("|"))));
    }
    match regex_check(matcher) {
        Ok(()) => Ok(Some(matcher.to_string())),
        Err(err) => Err(format!("matcher {matcher:?} is not an expression Codex can read ({err})")),
    }
}

fn regex_lite_escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A light check of an expression against what Codex's `regex` crate refuses: look-around and
/// back-references, which JavaScript has and Rust's engine does not.
fn regex_check(pattern: &str) -> Result<(), String> {
    for refused in ["(?=", "(?!", "(?<=", "(?<!"] {
        if pattern.contains(refused) {
            return Err(format!("look-around `{refused}`"));
        }
    }
    let bytes = pattern.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'\\' && bytes.get(index + 1).is_some_and(|next| next.is_ascii_digit() && *next != b'0') {
            return Err("a back-reference".to_string());
        }
    }
    let mut depth: i32 = 0;
    for c in pattern.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return Err("unbalanced parentheses".to_string());
        }
    }
    if depth != 0 {
        return Err("unbalanced parentheses".to_string());
    }
    Ok(())
}

/// The hook groups of one settings file's JSON.
pub fn groups_from_settings(settings: &Value, origin: Origin, shim: &dyn Fn(Origin, &str) -> String, plan: &mut Plan, file: &Path) {
    let Some(hooks) = settings.get("hooks").and_then(Value::as_object) else { return };
    for (event, groups) in hooks {
        if !EVENTS.contains(&event.as_str()) {
            plan.notes.push(format!("{event} hooks in {} are skipped: Codex has no {event} event", file.display()));
            continue;
        }
        let Some(groups) = groups.as_array() else { continue };
        for group in groups {
            let matcher = match translate_matcher(group.get("matcher").and_then(Value::as_str)) {
                Ok(matcher) => matcher,
                Err(reason) => {
                    plan.notes.push(format!("a {event} hook in {} is skipped: {reason}", file.display()));
                    continue;
                }
            };
            let mut handlers = Vec::new();
            for handler in group.get("hooks").and_then(Value::as_array).into_iter().flatten() {
                let kind = handler.get("type").and_then(Value::as_str).unwrap_or("command");
                let Some(command) = handler.get("command").and_then(Value::as_str).filter(|_| kind == "command") else {
                    plan.notes.push(format!("a {kind} hook for {event} in {} is skipped: only command hooks are run", file.display()));
                    continue;
                };
                handlers.push(Handler {
                    command: shim(origin, command),
                    timeout: handler.get("timeout").and_then(Value::as_i64).unwrap_or(DEFAULT_TIMEOUT_S),
                    status_message: handler.get("statusMessage").and_then(Value::as_str).map(str::to_string),
                });
            }
            if !handlers.is_empty() {
                plan.groups.push(Group {
                    event: event.clone(),
                    matcher,
                    handlers,
                    trusted: origin != Origin::Project,
                    context_limit: None,
                });
            }
        }
    }
}

/// The shim command Codex runs for a hook: this binary, `compat hook-shim`, and the user's
/// command, quoted for the shell Codex runs hooks through on this platform.
pub fn shim_command(exe: &Path, command: &str) -> String {
    shim_command_for(exe, command, cfg!(windows))
}

/// Keep the user's command as one word. Windows passes it as hex inside the encoded launcher
/// script, so neither the outer shell nor PowerShell interprets it.
pub fn shim_command_for(exe: &Path, command: &str, windows: bool) -> String {
    hook_command_for(exe, "hook-shim", command, windows)
}

/// The command that runs `ragon compat <subcommand>` with the user's command, for either shell.
fn hook_command_for(exe: &Path, subcommand: &str, command: &str, windows: bool) -> String {
    if windows {
        crate::compaction::windows_hook_command(exe, &format!("compat {subcommand} --hex {}", hex_word(command)))
    } else {
        format!("{} compat {subcommand} -- {}", shell_word(&exe.display().to_string()), shell_word(command))
    }
}

/// Text as a word every shell passes through untouched: its UTF-8 bytes in lowercase hex.
pub fn hex_word(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02x}")).collect()
}

/// The text of a [`hex_word`], or None when the word is not one.
pub fn from_hex_word(word: &str) -> Option<String> {
    if word.len() % 2 != 0 || !word.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..word.len()).step_by(2).map(|index| u8::from_str_radix(&word[index..index + 2], 16).ok()).collect();
    String::from_utf8(bytes?).ok()
}

/// A string as one POSIX shell word.
pub fn shell_word(text: &str) -> String {
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+=:@%".contains(c)) {
        return text.to_string();
    }
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Codex's trust hash for one handler of a group, from the same identity Codex builds:
/// `{event_name, hooks: [handler], matcher?}`, each key in order, hashed with SHA-256.
pub fn trust_hash(event: &str, matcher: Option<&str>, handler: &Handler, context_limit: Option<i64>) -> String {
    use sha2::Digest;
    let mut fields = serde_json::Map::new();
    if let Some(limit) = context_limit.filter(|limit| *limit != 2_500) {
        fields.insert("additionalContextLimit".to_string(), json!(limit));
    }
    fields.insert("async".to_string(), json!(false));
    fields.insert("command".to_string(), json!(handler.command));
    if let Some(message) = &handler.status_message {
        fields.insert("statusMessage".to_string(), json!(message));
    }
    fields.insert("timeout".to_string(), json!(handler.timeout));
    fields.insert("type".to_string(), json!("command"));
    let mut identity = serde_json::Map::new();
    identity.insert("event_name".to_string(), json!(event_label(event)));
    identity.insert("hooks".to_string(), json!([Value::Object(fields)]));
    if let Some(matcher) = matcher {
        identity.insert("matcher".to_string(), json!(matcher));
    }
    let serialized = serde_json::to_vec(&Value::Object(identity)).unwrap_or_default();
    let hex: String = sha2::Sha256::digest(serialized).iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256:{hex}")
}

/// The source Codex names in the trust key of a hook given with `-c`: its session-flags layer's
/// synthetic path (`hooks/src/engine/discovery.rs`, `synthetic_layer_path`), resolved against `/`,
/// or against `C:\` on Windows, where it reads `C:\<session-flags>\config.toml`. Keys in the Unix
/// form left every hook of the mode untrusted on Windows, so Codex ran none of them, `CLAUDE.md`'s
/// and the permission guard included (WINDOWS_ARM §23.4 W1).
pub fn session_flags_source(windows: bool) -> &'static str {
    if windows { r"C:\<session-flags>\config.toml" } else { "/<session-flags>/config.toml" }
}

/// `PreToolUse` → `pre_tool_use`, as Codex names events in trust keys and hashes.
pub fn event_label(event: &str) -> String {
    let mut label = String::new();
    for (index, c) in event.chars().enumerate() {
        if c.is_ascii_uppercase() && index > 0 {
            label.push('_');
        }
        label.push(c.to_ascii_lowercase());
    }
    label
}

fn toml_string(text: &str) -> String {
    toml::Value::String(text.to_string()).to_string()
}

/// The one `-c hooks={…}` setting for a plan: every group under its event, and the trust entries of
/// the trusted ones, keyed by their place among the session-flags groups of their event.
pub fn setting(plan: &Plan) -> Option<String> {
    if plan.groups.is_empty() {
        return None;
    }
    let mut events: Vec<&str> = Vec::new();
    for group in &plan.groups {
        if !events.contains(&group.event.as_str()) {
            events.push(&group.event);
        }
    }
    let mut parts = Vec::new();
    let mut state = Vec::new();
    for event in events {
        let mut groups = Vec::new();
        for (index, group) in plan.groups.iter().filter(|group| group.event == event).enumerate() {
            let handlers: Vec<String> = group
                .handlers
                .iter()
                .map(|handler| {
                    let mut fields = vec![
                        "type=\"command\"".to_string(),
                        format!("command={}", toml_string(&handler.command)),
                        format!("timeout={}", handler.timeout),
                    ];
                    if let Some(message) = &handler.status_message {
                        fields.push(format!("statusMessage={}", toml_string(message)));
                    }
                    if let Some(limit) = group.context_limit {
                        fields.push(format!("additionalContextLimit={limit}"));
                    }
                    format!("{{{}}}", fields.join(", "))
                })
                .collect();
            let matcher = group.matcher.as_deref().map(|m| format!("matcher={}, ", toml_string(m))).unwrap_or_default();
            groups.push(format!("{{{matcher}hooks=[{}]}}", handlers.join(", ")));
            if group.trusted {
                for (handler_index, handler) in group.handlers.iter().enumerate() {
                    let key = format!("{}:{}:{index}:{handler_index}", session_flags_source(cfg!(windows)), event_label(event));
                    let hash = trust_hash(event, group.matcher.as_deref(), handler, group.context_limit);
                    state.push(format!("{}={{trusted_hash={}}}", toml_string(&key), toml_string(&hash)));
                }
            }
        }
        parts.push(format!("{event}=[{}]", groups.join(", ")));
    }
    if !state.is_empty() {
        parts.push(format!("state={{{}}}", state.join(", ")));
    }
    Some(format!("hooks={{{}}}", parts.join(", ")))
}

/// The memory hook (compat_memory.rs) as a group of the plan, first among `SessionStart`'s.
pub fn memory_group(command: &str) -> Group {
    let hook = &crate::compat_memory::MEMORY_HOOK;
    Group {
        event: hook.event.to_string(),
        matcher: Some(hook.matcher.to_string()),
        handlers: vec![Handler { command: command.to_string(), timeout: hook.timeout, status_message: None }],
        trusted: true,
        context_limit: hook.context_limit,
    }
}

/// Reads every settings file's hooks into a plan, after the memory group. A repository's hooks
/// only when `project_trusted`.
pub fn plan_for(
    files: &[(PathBuf, Origin)],
    project_trusted: bool,
    memory: Option<Group>,
    shim: &dyn Fn(Origin, &str) -> String,
) -> Plan {
    let mut plan = Plan::default();
    plan.groups.extend(memory);
    let mut parsed = Vec::new();
    for (path, origin) in files {
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        match serde_json::from_str::<Value>(&text) {
            Ok(settings) => parsed.push((path.clone(), *origin, settings)),
            Err(err) => plan.notes.push(format!("{} is not JSON ({err}); its hooks are skipped", path.display())),
        }
    }
    let disables = |settings: &Value| settings.get("disableAllHooks").and_then(Value::as_bool) == Some(true);
    let disabled_by = |wanted: Origin| parsed.iter().any(|(_, origin, settings)| *origin == wanted && disables(settings));
    if disabled_by(Origin::Managed) {
        plan.notes.push("disableAllHooks is set: no hook from Claude Code's settings runs".to_string());
        return plan;
    }
    let only_managed = disabled_by(Origin::User) || (project_trusted && disabled_by(Origin::Project));
    if only_managed {
        plan.notes.push("disableAllHooks is set: no hook from Claude Code's settings runs, except the managed ones".to_string());
    }
    for (path, origin, settings) in parsed {
        if only_managed && origin != Origin::Managed {
            continue;
        }
        if origin == Origin::Project && !project_trusted {
            if disables(&settings) {
                plan.notes.push(format!("disableAllHooks in {} is not read until this folder is trusted", path.display()));
            }
            if settings.get("hooks").is_some() {
                plan.notes.push(format!(
                    "the hooks in {} wait until this folder is trusted (Codex asks when a session starts here)",
                    path.display()
                ));
            }
            continue;
        }
        groups_from_settings(&settings, origin, shim, &mut plan, &path);
    }
    plan
}

/// The session's hook settings in the mode: the memory hook, then the settings files' hooks.
pub fn prepare(
    codex_home: &Path,
    cwd: &Path,
    extra_rules: &[(crate::compat_permissions::Kind, String)],
    takeover_level: Option<crate::airgapped::Level>,
) -> Plan {
    let bare = std::env::var_os(crate::compat_print::BARE_ENV).is_some();
    let Ok(exe) = std::env::current_exe() else { return Plan::default() };
    let root = crate::compat_tui::project_root(cwd);
    let files = if bare || takeover_level == Some(crate::airgapped::Level::On) {
        Vec::new()
    } else {
        settings_files(&root, ragon_node_locator::home_dir().as_deref(), Path::new(MANAGED_SETTINGS))
    };
    let trusted = ragon_skills::catalog::is_trusted(codex_home, &root);
    let memory = (!bare).then(|| {
        let command = crate::compat_memory::hook_command(&exe);
        let command = if takeover_level.is_some() {
            format!("{command} --rules")
        } else {
            command
        };
        memory_group(&command)
    });
    let shim = |origin: Origin, command: &str| match (takeover_level, origin) {
        (Some(_), Origin::Project) => {
            let subcommand = format!("takeover-hook {}", hex_word(&root.to_string_lossy()));
            hook_command_for(&exe, &subcommand, command, cfg!(windows))
        }
        // The user's own and the managed hooks do not depend on the project or its trust.
        (Some(_), Origin::User | Origin::Managed) => hook_command_for(&exe, "takeover-user-hook", command, cfg!(windows)),
        (None, _) => shim_command(&exe, command),
    };
    let mut plan = plan_for(&files, trusted, memory, &shim);
    // Claude Code's permission rules, enforced by one `PreToolUse` hook (compat_permissions.rs).
    if !bare {
        plan.groups.push(Group {
            event: "PreToolUse".to_string(),
            matcher: None,
            handlers: vec![Handler {
                command: crate::compat_permissions::guard_command(&exe, extra_rules),
                timeout: DEFAULT_TIMEOUT_S,
                status_message: None,
            }],
            trusted: true,
            context_limit: None,
        });
    }
    plan
}

/// What a takeover session at `/airgapped on` says about the settings files' hooks, which
/// [`prepare`] leaves out there. None when there is no hook to leave out.
pub fn airgapped_line(codex_home: &Path, cwd: &Path) -> Option<String> {
    let root = crate::compat_tui::project_root(cwd);
    let files = settings_files(&root, ragon_node_locator::home_dir().as_deref(), Path::new(MANAGED_SETTINGS));
    let trusted = ragon_skills::catalog::is_trusted(codex_home, &root);
    airgapped_line_for(&plan_for(&files, trusted, None, &|_, command| command.to_owned()))
}

fn airgapped_line_for(plan: &Plan) -> Option<String> {
    let count: usize = plan.groups.iter().map(|group| group.handlers.len()).sum();
    (count > 0).then(|| format!("⚠️  /airgapped is on: {count} hook(s) of your Claude Code settings are left out and check nothing."))
}

/// The pre-write folder snapshot hook of desk work (`ragon desk snapshot`, SPEC DESK_WORK §7.3)
/// as one trusted `PreToolUse` group on `Bash|apply_patch`. The hook snapshots desk folders into
/// `$CODEX_HOME/desk/undo/<folder-id>/` and exits `0` with empty stdout, leaving Codex's native
/// approval and sandbox decisions untouched.
pub fn snapshot_group(exe: &Path, windows: bool) -> Group {
    let command = if windows {
        crate::compaction::windows_hook_command(exe, "desk snapshot")
    } else {
        format!("{} desk snapshot", shell_word(&exe.display().to_string()))
    };
    Group {
        event: "PreToolUse".to_string(),
        matcher: Some("Bash|apply_patch".to_string()),
        handlers: vec![Handler { command, timeout: DEFAULT_TIMEOUT_S, status_message: None }],
        trusted: true,
        context_limit: None,
    }
}

/// The look reminder hook of desk work (`ragon desk look-hook`, SPEC DESK_WORK §5.2) as two trusted
/// groups: a `PostToolUse` on the shell and `view_image` that records the pages a `ragon desk
/// check` rendered, and a `Stop` that blocks the end of a turn once when none of them was viewed.
pub fn look_groups(exe: &Path, windows: bool) -> Vec<Group> {
    let command = if windows {
        crate::compaction::windows_hook_command(exe, "desk look-hook")
    } else {
        format!("{} desk look-hook", shell_word(&exe.display().to_string()))
    };
    [("PostToolUse", Some("Bash|view_image")), ("Stop", None)]
        .into_iter()
        .map(|(event, matcher)| Group {
            event: event.to_string(),
            matcher: matcher.map(str::to_string),
            handlers: vec![Handler { command: command.clone(), timeout: 10, status_message: None }],
            trusted: true,
            context_limit: None,
        })
        .collect()
}

/// Finish the session's hook override after all launcher MCP declarations are in the arguments.
pub fn with_hooks(args: Vec<std::ffi::OsString>, plan: Plan, codex_home: &Path) -> Vec<std::ffi::OsString> {
    let bare = std::env::var_os(crate::compat_print::BARE_ENV).is_some();
    with_hooks_in(args, plan, codex_home, bare, cfg!(windows))
}

fn with_hooks_in(
    args: Vec<std::ffi::OsString>,
    plan: Plan,
    codex_home: &Path,
    bare: bool,
    windows: bool,
) -> Vec<std::ffi::OsString> {
    if windows {
        // The launcher's own hook lines start their program without PowerShell (patch 0060).
        let _ = codex_hooks::RAGON_DIRECT.set(crate::compaction::direct_windows_hook);
        // Everybody else's start in the session's folder, whatever its name (patch 0061).
        let _ = codex_hooks::RAGON_LINE.set(crate::compaction::windows_hook_line_in);
    }
    let mut plan = plan;
    // Desk work hooks (`ragon desk snapshot` pre-write undo capture and `ragon desk look-hook`
    // rendered-page reminder) run in every non-bare session mode.
    if !bare && let Ok(exe) = std::env::current_exe() {
        plan.groups.push(snapshot_group(&exe, windows));
        plan.groups.extend(look_groups(&exe, windows));
    }
    #[cfg(unix)]
    let (plan, mut settings) = {
        let environment = std::env::current_exe().ok().and_then(|exe| {
            let nonce: [u8; 12] = rand::random();
            let nonce: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
            let channel = codex_home.join("browser/turns").join(nonce);
            add_browser_hooks(&args, &mut plan, &exe, channel.to_str()?)
        });
        (plan, environment.into_iter().collect::<Vec<_>>())
    };
    #[cfg(not(unix))]
    let mut settings = {
        let _ = codex_home;
        Vec::new()
    };
    settings.extend(setting(&plan));
    crate::compat_tui::with_settings(args, &settings)
}

/// Only the launcher browser command gets the socket channel and trusted hook groups.
#[cfg(unix)]
fn add_browser_hooks(args: &[std::ffi::OsString], plan: &mut Plan, exe: &Path, channel: &str) -> Option<String> {
    let argv: Vec<String> = args.iter().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let mut command = None;
    let mut browser_args = None;
    // A server declared switched off gets its channel too: the desktop's `@Browser` switches it on for
    // one chat, and the app-server drops a browser server that has none (browser_turns.rs).
    for setting in crate::option_values(&argv, &["-c", "--config"]) {
        let Some((key, raw)) = setting.split_once('=') else { continue };
        match key.trim() {
            "mcp_servers.ragon_browser.command" => {
                command = toml::from_str::<toml::Table>(&format!("value = {raw}"))
                    .ok().and_then(|table| table.get("value")?.as_str().map(str::to_owned));
            }
            "mcp_servers.ragon_browser.args" => {
                browser_args = toml::from_str::<toml::Table>(&format!("value = {raw}"))
                    .ok().and_then(|mut table| table.remove("value"));
            }
            _ => {}
        }
    }
    let serves_browser = browser_args.as_ref().and_then(toml::Value::as_array).is_some_and(|args| {
        args.first().and_then(toml::Value::as_str) == Some("browser")
            && args.get(1).and_then(toml::Value::as_str) == Some("serve")
    });
    if command.as_deref() != exe.to_str() || !serves_browser {
        return None;
    }
    let command = format!("{} browser turn-ended {}", shell_word(exe.to_str()?), shell_word(channel));
    // Codex can continue after a Stop hook. The lifecycle extension owns completion
    // and also handles abort when the optional command hook is disabled.
    plan.groups.push(Group {
        event: "Interrupt".into(),
        matcher: None,
        handlers: vec![Handler { command, timeout: 1, status_message: None }],
        trusted: true,
        context_limit: None,
    });
    Some(format!("mcp_servers.ragon_browser.env.{}={}", ragon_browser::CHANNEL_ENV, toml_string(channel)))
}

// -- the shim ---------------------------------------------------------------------------------

/// A Codex `apply_patch` as the file tool Claude Code would have used: `Write` for a patch that
/// only adds files, `Edit` otherwise, with the first file's fields.
pub fn file_tool_input(patch: &str, cwd: &Path) -> (String, Value) {
    let mut adds = Vec::new();
    let mut others = Vec::new();
    let mut current: Option<(String, bool, Vec<String>, Vec<String>)> = None;
    let mut flush = |current: &mut Option<(String, bool, Vec<String>, Vec<String>)>| {
        if let Some((path, is_add, old, new)) = current.take() {
            if is_add {
                adds.push((path, new.join("\n")));
            } else {
                others.push((path, old.join("\n"), new.join("\n")));
            }
        }
    };
    for line in patch.lines() {
        if let Some(path) = line.strip_prefix("*** Add File: ") {
            flush(&mut current);
            current = Some((path.trim().to_string(), true, Vec::new(), Vec::new()));
        } else if let Some(path) = line.strip_prefix("*** Update File: ").or_else(|| line.strip_prefix("*** Delete File: ")) {
            flush(&mut current);
            current = Some((path.trim().to_string(), false, Vec::new(), Vec::new()));
        } else if line.starts_with("*** ") {
            continue;
        } else if let Some((_, _, old, new)) = current.as_mut() {
            if let Some(text) = line.strip_prefix('+') {
                new.push(text.to_string());
            } else if let Some(text) = line.strip_prefix('-') {
                old.push(text.to_string());
            } else if let Some(text) = line.strip_prefix(' ') {
                old.push(text.to_string());
                new.push(text.to_string());
            }
        }
    }
    flush(&mut current);
    let absolute = |path: &str| {
        let path = Path::new(path);
        if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) }.display().to_string()
    };
    if others.is_empty()
        && let Some((path, content)) = adds.first()
    {
        return ("Write".to_string(), json!({"file_path": absolute(path), "content": content}));
    }
    let (path, old, new) = others.first().cloned().unwrap_or_default();
    ("Edit".to_string(), json!({"file_path": absolute(&path), "old_string": old, "new_string": new, "replace_all": false}))
}

/// Codex's hook input as Claude Code documents it.
pub fn translate_input(mut input: Value) -> Value {
    let cwd = PathBuf::from(input["cwd"].as_str().unwrap_or("."));
    match input["tool_name"].as_str() {
        Some("apply_patch") => {
            let patch = input["tool_input"]["command"].as_str().unwrap_or_default().to_string();
            let (name, tool_input) = file_tool_input(&patch, &cwd);
            input["tool_name"] = json!(name);
            input["tool_input"] = tool_input;
        }
        Some("spawn_agent") => input["tool_name"] = json!("Agent"),
        _ => {}
    }
    // `permission_mode` is left as Codex gives it: Codex already uses Claude Code's names.
    input
}

/// A hook's stdout with the decisions Codex refuses taken out, and a note for each.
pub fn translate_output(stdout: &str, event: &str) -> (String, Vec<String>) {
    let Ok(mut output) = serde_json::from_str::<Value>(stdout.trim()) else { return (stdout.to_string(), Vec::new()) };
    let mut notes = Vec::new();
    if let Some(specific) = output.get_mut("hookSpecificOutput").and_then(Value::as_object_mut) {
        let decision = specific.get("permissionDecision").and_then(Value::as_str).map(str::to_string);
        let updated = specific.contains_key("updatedInput");
        let keep = match decision.as_deref() {
            Some("allow") => updated && event == "PreToolUse",
            Some("ask") | Some("defer") => false,
            _ => true,
        };
        if !keep {
            specific.remove("permissionDecision");
            specific.remove("permissionDecisionReason");
            specific.remove("updatedInput");
            notes.push(format!(
                "the hook's permissionDecision {:?} is not one Codex takes; its own approval applies instead",
                decision.unwrap_or_default()
            ));
        }
        if specific.keys().all(|key| key == "hookEventName") {
            output.as_object_mut().map(|object| object.remove("hookSpecificOutput"));
        }
    }
    (output.to_string(), notes)
}

/// The shell a user's hook command runs in, as Claude Code runs it: `/bin/sh -c` on Unix. On
/// Windows Claude Code runs hooks in Git Bash; so does the shim when it finds one
/// (`CLAUDE_CODE_GIT_BASH_PATH`, as Claude Code reads it, or the `bash.exe` beside `git.exe` on
/// `PATH`), and otherwise `cmd.exe /C`, given the user's command as it is written.
fn hook_shell(command: &str) -> std::process::Command {
    #[cfg(windows)]
    {
        let bash = git_bash().and_then(|bash| ragon_safegit::programs::given(bash).and_then(|bash| bash.into_program()).ok());
        if let Some(mut shell) = bash {
            shell.arg("-c").arg(command);
            return shell;
        }
        use std::os::windows::process::CommandExt;
        let mut shell = std::process::Command::new(ragon_safegit::programs::shell());
        shell.arg("/C").raw_arg(format!("\"{command}\""));
        shell
    }
    #[cfg(not(windows))]
    {
        let mut shell = std::process::Command::new("/bin/sh");
        shell.arg("-c").arg(command);
        shell
    }
}

/// Git for Windows' `bash.exe`: `CLAUDE_CODE_GIT_BASH_PATH`, else the one beside the `git.exe` on
/// `PATH` (`Git\cmd\git.exe` or `Git\bin\git.exe` → `Git\bin\bash.exe`). Never WSL's
/// `System32\bash.exe`, which would run the hook in another system.
#[cfg(windows)]
fn git_bash() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("CLAUDE_CODE_GIT_BASH_PATH").map(PathBuf::from).filter(|path| ragon_safegit::programs::is_full(path) && path.is_file()) {
        return Some(path);
    }
    ragon_safegit::programs::folders(std::env::var_os("PATH").as_deref()).into_iter().filter(|dir| dir.join("git.exe").is_file()).find_map(|dir| {
        let git_root = dir.parent()?;
        [git_root.join("bin").join("bash.exe"), git_root.join("usr").join("bin").join("bash.exe")].into_iter().find(|bash| bash.is_file())
    })
}

/// Whose hook the shim runs, which decides where it may run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caller<'a> {
    /// `ragon --compat claude`.
    Mode,
    /// The takeover, for the user's own and the managed hooks: in every folder.
    TakeoverUser,
    /// The takeover, for the hooks of the repository at this root: only there, while it is trusted.
    TakeoverProject(&'a Path),
}

/// `ragon compat hook-shim -- <command>`: runs the user's command with Claude Code's input and
/// passes its result back to Codex.
pub fn run_shim(args: &[String], caller: Caller) -> i32 {
    run_shim_with(args, caller, std::io::stdin(), |stdout| print!("{stdout}"))
}

fn run_shim_with(args: &[String], caller: Caller, mut source: impl std::io::Read, emit: impl FnOnce(&str)) -> i32 {
    use std::io::Write;
    let command = match args {
        [dashes, command] if dashes == "--" => Some(command.clone()),
        [flag, word] if flag == "--hex" => from_hex_word(word),
        _ => None,
    };
    let Some(command) = command else {
        eprintln!("usage: ragon compat hook-shim -- <command> | --hex <hex>");
        return 2;
    };
    let mut raw = String::new();
    let _ = source.read_to_string(&mut raw);
    let input = serde_json::from_str::<Value>(&raw).map(translate_input).unwrap_or(Value::Null);
    let event = input["hook_event_name"].as_str().unwrap_or_default().to_string();
    let cwd = input["cwd"].as_str().map(PathBuf::from).or_else(|| std::env::current_dir().ok()).unwrap_or_default();
    if let Caller::TakeoverProject(expected_root) = caller {
        let root = crate::compat_tui::project_root(&cwd);
        if !crate::compat::same_file(expected_root, &root)
            || !codex_utils_home_dir::find_codex_home()
                .is_ok_and(|home| ragon_skills::catalog::is_trusted(home.as_path(), &root))
        {
            return 0;
        }
    }
    if caller != Caller::Mode {
        let Some(session_id) = input["session_id"].as_str() else { return 0 };
        let session = std::env::var("CODEX_SESSION_ID").unwrap_or_default();
        let environment = std::env::var(ragon_airgapped::ENV_VAR).ok();
        if ragon_airgapped::resolve_in(&[session_id, &session], environment, &cwd).level == crate::airgapped::Level::On {
            return 0;
        }
    }
    let mut child = match hook_shell(&command)
        .current_dir(&cwd)
        .env("CLAUDE_PROJECT_DIR", crate::compat_tui::project_root(&cwd))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            eprintln!("could not run the hook: {err}");
            return 1;
        }
    };
    let output = std::thread::scope(|scope| {
        if let Some(mut stdin) = child.stdin.take() {
            let text = if input.is_null() { raw } else { input.to_string() };
            // Drain stdout while the child is reading stdin. Dropping stdin also sends EOF.
            scope.spawn(move || {
                let _ = stdin.write_all(text.as_bytes());
            });
        }
        child.wait_with_output()
    });
    let Ok(output) = output else { return 1 };
    let code = output.status.code().unwrap_or(1);
    let mut stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if caller != Caller::Mode
        && code == 0
        && let Ok(mut value) = serde_json::from_str::<Value>(&stdout)
        && let Some(specific) = value.get_mut("hookSpecificOutput").and_then(Value::as_object_mut)
        && specific.get("permissionDecision").and_then(Value::as_str) == Some("allow")
    {
        specific.remove("updatedInput");
        stdout = value.to_string();
    }
    let (stdout, notes) = if code == 0 { translate_output(&stdout, &event) } else { (stdout, Vec::new()) };
    emit(&stdout);
    for note in notes {
        eprintln!("{note}");
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shim(_: Origin, command: &str) -> String {
        shim_command_for(Path::new("/opt/ragon"), command, false)
    }

    #[cfg(unix)]
    const STREAMING_HOOK_FIXTURE: &str = "compat_hooks::tests::streaming_hook_fixture";

    #[cfg(unix)]
    #[test]
    #[ignore = "fixture invoked as a subprocess by the streaming hook test"]
    fn streaming_hook_fixture() {
        use std::io::{Read, Write};

        // Make a blocked shim test fail in bounded time on the unfixed code.
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(8));
            std::process::exit(99);
        });
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(&vec![b'x'; 2 * 1024 * 1024]).unwrap();
        stdout.flush().unwrap();

        let mut input = String::new();
        std::io::stdin().read_to_string(&mut input).unwrap();
        let event: Value = serde_json::from_str(&input).unwrap();
        assert_eq!(event["large_input"].as_str().unwrap().len(), 2 * 1024 * 1024);
        writeln!(stdout, "fixture-read-all-input").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn streaming_hook_can_read_and_write_large_tool_results() {
        let executable = std::env::current_exe().unwrap();
        // Keep the fixture in this case's private home without the launcher test
        // wrapper replacing its piped stdin and stdout.
        let case = tempfile::NamedTempFile::new_in(std::env::var_os("HOME").unwrap()).unwrap();
        std::fs::write(case.path(), STREAMING_HOOK_FIXTURE).unwrap();
        let command = format!(
            "RAGON_TEST_CASE_FILE={} exec {} --exact {STREAMING_HOOK_FIXTURE} --ignored --nocapture",
            shell_word(case.path().to_str().unwrap()),
            shell_word(executable.to_str().unwrap()),
        );
        let input = json!({"hook_event_name":"PostToolUse", "large_input":"y".repeat(2 * 1024 * 1024)}).to_string();
        let mut output = String::new();
        let code = run_shim_with(&["--".into(), command], Caller::Mode, input.as_bytes(), |stdout| output.push_str(stdout));
        assert_eq!(code, 0, "the hook did not finish its pipe exchange");
        assert!(output.contains(&"x".repeat(2 * 1024 * 1024)));
        assert!(output.contains("fixture-read-all-input"));
    }

    #[test]
    fn every_event_named_here_is_one_the_pinned_codex_has() {
        // The launcher's tests run in the build's export, beside Codex's crates: a Codex bump that
        // renames or drops an event fails here instead of in a user's session.
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../protocol/src/protocol.rs");
        let source = std::fs::read_to_string(&file).unwrap_or_else(|err| panic!("{}: {err}", file.display()));
        let body = source.split("pub enum HookEventName {").nth(1).and_then(|rest| rest.split('}').next()).expect("HookEventName");
        let codex: Vec<&str> = body
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with("//") && !line.starts_with('#'))
            .map(|line| line.trim_end_matches(','))
            .filter(|name| !name.is_empty())
            .collect();
        let missing: Vec<&&str> = EVENTS.iter().filter(|event| !codex.contains(event)).collect();
        assert!(missing.is_empty(), "not events of the pinned Codex: {missing:?} (it has {codex:?})");
    }

    #[test]
    fn matchers_become_what_codex_reads() {
        assert_eq!(translate_matcher(None), Ok(None));
        assert_eq!(translate_matcher(Some("*")), Ok(None));
        assert_eq!(translate_matcher(Some("Bash")), Ok(Some("Bash".into())));
        assert_eq!(translate_matcher(Some("Edit|Write|MultiEdit")), Ok(Some("Edit|Write".into())));
        assert_eq!(translate_matcher(Some("Edit, Write")), Ok(Some("Edit|Write".into())));
        assert_eq!(translate_matcher(Some("code-reviewer")), Ok(Some("^(?:code\\-reviewer)$".into())));
        assert_eq!(translate_matcher(Some("mcp__memory__.*")), Ok(Some("mcp__memory__.*".into())));
        assert!(translate_matcher(Some("^(?!Bash).*")).is_err());
    }

    #[test]
    fn hooks_merge_from_every_file_and_a_repositorys_wait_for_trust() {
        let root = std::env::temp_dir().join(format!("ragon-compat-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home/.claude")).unwrap();
        std::fs::create_dir_all(root.join("repo/.claude")).unwrap();
        std::fs::write(
            root.join("home/.claude/settings.json"),
            r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"~/bin/guard.sh"}]}],
                "Notification":[{"hooks":[{"type":"command","command":"notify"}]}]}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("repo/.claude/settings.json"),
            r#"{"hooks":{"PostToolUse":[{"matcher":"Edit|Write","hooks":[{"type":"command","command":"npm run lint","timeout":30},{"type":"http","url":"http://x"}]}]}}"#,
        )
        .unwrap();
        let files = settings_files(&root.join("repo"), Some(&root.join("home")), &root.join("managed.json"));
        let untrusted = plan_for(&files, false, Some(memory_group("/opt/ragon compat memory")), &shim);
        assert_eq!(untrusted.groups.len(), 2, "{:?}", untrusted.groups);
        assert!(untrusted.notes.iter().any(|n| n.contains("Notification hooks")));
        assert!(untrusted.notes.iter().any(|n| n.contains("wait until this folder is trusted")));
        let trusted = plan_for(&files, true, Some(memory_group("/opt/ragon compat memory")), &shim);
        assert_eq!(trusted.groups.len(), 3);
        let lint = &trusted.groups[2];
        assert_eq!((lint.event.as_str(), lint.matcher.as_deref(), lint.trusted), ("PostToolUse", Some("Edit|Write"), false));
        assert_eq!(lint.handlers[0].command, "/opt/ragon compat hook-shim -- 'npm run lint'");
        assert_eq!(lint.handlers[0].timeout, 30);
        assert!(trusted.notes.iter().any(|n| n.contains("http hook")));
        // disableAllHooks anywhere: only the mode's own memory hook is left.
        std::fs::write(root.join("repo/.claude/settings.local.json"), r#"{"disableAllHooks": true}"#).unwrap();
        let off = plan_for(&files, true, Some(memory_group("/opt/ragon compat memory")), &shim);
        assert_eq!(off.groups.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_setting_is_one_table_with_trust_for_the_users_hooks_only() {
        let plan = Plan {
            groups: vec![
                memory_group("/opt/ragon compat memory"),
                Group {
                    event: "SessionStart".into(),
                    matcher: None,
                    handlers: vec![Handler { command: shim(Origin::User, "echo hi"), timeout: 60, status_message: None }],
                    trusted: true,
                    context_limit: None,
                },
                Group {
                    event: "PreToolUse".into(),
                    matcher: Some("Bash".into()),
                    handlers: vec![Handler { command: shim(Origin::Project, "./check.sh"), timeout: 60, status_message: Some("checking".into()) }],
                    trusted: false,
                    context_limit: None,
                },
            ],
            notes: vec![],
        };
        let text = setting(&plan).unwrap();
        let table: toml::Table = toml::from_str(&text).unwrap();
        let hooks = &table["hooks"];
        assert_eq!(hooks["SessionStart"].as_array().unwrap().len(), 2);
        assert_eq!(hooks["PreToolUse"][0]["hooks"][0]["statusMessage"].as_str(), Some("checking"));
        let state = hooks["state"].as_table().unwrap();
        let keys: Vec<&String> = state.keys().collect();
        let source = session_flags_source(cfg!(windows));
        let (first, second) = (format!("{source}:session_start:0:0"), format!("{source}:session_start:1:0"));
        assert_eq!(keys, [&first, &second]);
        // The memory group's entry is the hash compat_memory computes for it.
        assert_eq!(
            state[&format!("{source}:session_start:0:0")]["trusted_hash"].as_str(),
            Some(crate::compaction::hook_hash_for("/opt/ragon compat memory", &crate::compat_memory::MEMORY_HOOK).as_str())
        );
        assert_eq!(setting(&Plan::default()), None);
    }

    #[cfg(unix)]
    #[test]
    fn browser_hooks_join_the_existing_plan_and_match_codex_trust() {
        #[derive(serde::Serialize)]
        struct Identity<'a> {
            event_name: &'a str,
            #[serde(flatten)]
            group: codex_config::MatcherGroup,
        }

        let exe = Path::new("/opt/Ragon Tools/ragon");
        let channel = "/opt/Ragon Data/browser/turns/1234567890abcdefabcdef12";
        let mut plan = Plan::default();
        let mut args: Vec<std::ffi::OsString> = [
            "ragon", "-c", r#"mcp_servers.ragon_browser.command="/opt/Ragon Tools/ragon""#,
            "-c", r#"mcp_servers.ragon_browser.args=["browser", "serve"]"#, "app-server",
        ].into_iter().map(Into::into).collect();
        assert_eq!(add_browser_hooks(&args[..1], &mut plan, exe, channel), None);
        args.extend(["-c", "mcp_servers.ragon_browser.enabled=false"].map(std::ffi::OsString::from));
        // Switched off for the session, on for one chat by `@Browser`: that chat's server needs the channel.
        let switched_off = add_browser_hooks(&args, &mut plan, exe, channel);
        assert!(plan.groups.len() == 1 && switched_off.is_some_and(|setting| setting.contains(channel)));
        plan = Plan::default();
        args.truncate(args.len() - 2);

        plan.groups.push(Group {
            event: "Stop".into(),
            matcher: None,
            handlers: vec![Handler { command: "./project-hook".into(), timeout: 30, status_message: None }],
            trusted: false,
            context_limit: None,
        });
        let environment = add_browser_hooks(&args, &mut plan, exe, channel).unwrap();
        assert_eq!(environment, r#"mcp_servers.ragon_browser.env.RAGON_BROWSER_TURN_CHANNEL="/opt/Ragon Data/browser/turns/1234567890abcdefabcdef12""#);
        let parsed: toml::Table = toml::from_str(&setting(&plan).unwrap()).unwrap();
        let hooks = &parsed["hooks"];
        assert_eq!(hooks["Stop"][0]["hooks"][0]["command"].as_str(), Some("./project-hook"));
        let state = hooks["state"].as_table().unwrap();
        assert_eq!(hooks["Stop"].as_array().unwrap().len(), 1);
        assert_eq!(state.len(), 1);

        let group = &hooks["Interrupt"][0];
        assert_eq!(group["hooks"][0]["command"].as_str(), Some("'/opt/Ragon Tools/ragon' browser turn-ended '/opt/Ragon Data/browser/turns/1234567890abcdefabcdef12'"));
        let key = format!("{}:interrupt:0:0", session_flags_source(false));
        let identity = toml::Value::try_from(Identity {
            event_name: "interrupt",
            group: group.clone().try_into().unwrap(),
        }).unwrap();
        assert_eq!(state[&key]["trusted_hash"].as_str(), Some(codex_config::version_for_toml(&identity).as_str()));
    }

    #[test]
    fn the_look_reminder_adds_a_shell_recorder_and_a_stop_beside_the_users_hooks() {
        let exe = Path::new("/opt/Ragon Tools/ragon");
        let mut plan = Plan::default();
        plan.groups.push(Group {
            event: "Stop".into(),
            matcher: None,
            handlers: vec![Handler { command: "./project-hook".into(), timeout: 30, status_message: None }],
            trusted: false,
            context_limit: None,
        });
        plan.groups.extend(look_groups(exe, false));
        let events: Vec<&str> = plan.groups.iter().map(|group| group.event.as_str()).collect();
        assert_eq!(events, ["Stop", "PostToolUse", "Stop"]);
        assert_eq!(plan.groups[1].matcher.as_deref(), Some("Bash|view_image"));
        assert_eq!(plan.groups[2].matcher, None);
        let command = "'/opt/Ragon Tools/ragon' desk look-hook";
        assert!(plan.groups[1..].iter().all(|group| group.trusted && group.handlers[0].command == command));
        assert!(!plan.groups[0].trusted && plan.groups[0].handlers[0].command == "./project-hook");
        // Codex reads the setting: user hooks stay, ours are trusted next to them.
        let parsed: toml::Table = toml::from_str(&setting(&plan).unwrap()).unwrap();
        let hooks = &parsed["hooks"];
        assert_eq!(hooks["Stop"].as_array().unwrap().len(), 2);
        assert_eq!(hooks["PostToolUse"][0]["matcher"].as_str(), Some("Bash|view_image"));
        assert_eq!(hooks["PostToolUse"][0]["hooks"][0]["command"].as_str(), Some(command));
        assert_eq!(hooks["state"].as_table().unwrap().len(), 2);
    }

    fn hooks_setting(args: &[std::ffi::OsString]) -> Option<toml::Table> {
        let text = args.iter().filter_map(|arg| arg.to_str()).find(|arg| arg.starts_with("hooks="))?;
        toml::from_str(text).ok()
    }

    #[test]
    fn a_default_session_registers_the_desk_snapshot_and_look_hooks_beside_the_users_hooks() {
        let home = std::path::PathBuf::from("/tmp/ragon-home-unused");
        let mut plan = Plan::default();
        plan.groups.push(Group {
            event: "Stop".into(),
            matcher: None,
            handlers: vec![Handler { command: "./project-hook".into(), timeout: 30, status_message: None }],
            trusted: false,
            context_limit: None,
        });
        for windows in [false, true] {
            let plan = Plan { groups: plan.groups.clone(), ..Plan::default() };
            let args = with_hooks_in(vec!["ragon".into()], plan, &home, false, windows);
            let parsed = hooks_setting(&args).expect("desk hooks registered");
            let hooks = &parsed["hooks"];
            let pre = hooks["PreToolUse"].as_array().unwrap();
            assert_eq!(pre.len(), 1);
            assert_eq!(pre[0]["matcher"].as_str(), Some("Bash|apply_patch"));
            let post = hooks["PostToolUse"].as_array().unwrap();
            assert_eq!(post.len(), 1);
            let stop = hooks["Stop"].as_array().unwrap();
            assert_eq!(stop.len(), 2);
            assert_eq!(stop[0]["hooks"][0]["command"].as_str(), Some("./project-hook"));
            let exe = std::env::current_exe().unwrap();
            for (group, args) in [(&pre[0], "desk snapshot"), (&post[0], "desk look-hook"), (&stop[1], "desk look-hook")] {
                let command = group["hooks"][0]["command"].as_str().unwrap();
                if windows {
                    let program = crate::compaction::powershell_literal(&exe.to_string_lossy());
                    let script = crate::compaction::decode_windows_hook_script(command).unwrap();
                    assert_eq!(script, format!("$ErrorActionPreference='Stop'; & {program} {args}; exit $LASTEXITCODE"));
                } else {
                    assert_eq!(command, format!("{} {args}", shell_word(&exe.to_string_lossy())));
                }
            }
        }
    }

    #[test]
    fn a_bare_session_registers_no_desk_hooks() {
        let args = with_hooks_in(vec!["ragon".into()], Plan::default(), Path::new("/tmp/ragon-home-unused"), true, false);
        assert!(hooks_setting(&args).is_none());
        assert!(args.iter().filter_map(|arg| arg.to_str()).all(|arg| !arg.contains("desk snapshot")));
    }

    #[test]
    fn on_windows_the_desk_commands_invoke_the_launcher() {
        let exe = Path::new(r"C:\Program Files\Ragon's bin\ragon.exe");
        let groups = look_groups(exe, true);
        let snap = snapshot_group(exe, true);
        for (command, args) in [
            (&snap.handlers[0].command, "desk snapshot"),
            (&groups[0].handlers[0].command, "desk look-hook"),
            (&groups[1].handlers[0].command, "desk look-hook"),
        ] {
            let script = crate::compaction::decode_windows_hook_script(command).unwrap();
            assert_eq!(script, format!(r"$ErrorActionPreference='Stop'; & 'C:\Program Files\Ragon''s bin\ragon.exe' {args}; exit $LASTEXITCODE"));
        }
        assert_eq!(snap.event, "PreToolUse");
        assert_eq!(snap.matcher.as_deref(), Some("Bash|apply_patch"));
        assert!(snap.trusted);
    }

    #[test]
    fn snapshot_hook_matchers_match_pinned_codex_write_tool_hook_names() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../core/src/tools/hook_names.rs");
        let source = std::fs::read_to_string(&file).unwrap_or_else(|err| panic!("{}: {err}", file.display()));
        assert!(
            source.contains("name: \"apply_patch\".to_string()"),
            "pinned Codex apply_patch canonical HookToolName changed in {}",
            file.display()
        );
        assert!(
            source.contains("Self::new(\"Bash\")"),
            "pinned Codex Bash canonical HookToolName changed in {}",
            file.display()
        );
        let snap = snapshot_group(Path::new("/opt/ragon"), false);
        let matchers: Vec<&str> = snap.matcher.as_deref().unwrap().split('|').collect();
        assert_eq!(matchers, ["Bash", "apply_patch"]);
    }

    #[cfg(unix)]
    #[test]
    fn snapshot_hook_end_to_end_via_ragon_desk_run_captures_and_restores_without_ask_or_deny() {
        use std::os::unix::fs::DirBuilderExt;

        let root = tempfile::tempdir().unwrap();
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        let home = root.path().join("home");
        let codex_home = home.join(".ragon");
        let desk = home.join("Documents/Ragon");
        let code = home.join("repo");
        builder.create(&home).unwrap();
        builder.create(&codex_home).unwrap();
        std::fs::create_dir_all(&desk).unwrap();
        std::fs::create_dir_all(&code).unwrap();
        std::fs::write(code.join("Cargo.toml"), b"[package]\nname = \"x\"\n").unwrap();

        let target = desk.join("proposal.docx");
        std::fs::write(&target, b"original-proposal").unwrap();

        // Code project PreToolUse produces empty stdout, exit 0, and creates no undo store.
        let code_payload = json!({
            "session_id": "thr-code",
            "turn_id": "turn-1",
            "cwd": code.to_str().unwrap(),
            "hook_event_name": "PreToolUse",
            "tool_name": "Bash",
            "tool_input": { "command": "rm -rf Cargo.toml" },
            "tool_use_id": "call-code",
        })
        .to_string();
        let mut out = Vec::new();
        assert_eq!(
            ragon_desk::snapshot::run_hook_with_io(
                code_payload.as_bytes(),
                &mut out,
                Some(&codex_home),
                Some(&code),
                Some(&home),
                None,
                None,
                ragon_desk::undo::Limits::default(),
            ),
            0
        );
        assert!(out.is_empty());
        assert!(!codex_home.join("desk/undo").exists());

        // Desk folder PreToolUse snapshots before overwrite, emits empty stdout (no ask/deny),
        // and `ragon desk undo` restores the prior file contents.
        let desk_payload = json!({
            "session_id": "thr-desk",
            "turn_id": "turn-1",
            "cwd": desk.to_str().unwrap(),
            "hook_event_name": "PreToolUse",
            "tool_name": "apply_patch",
            "tool_input": { "command": "*** Begin Patch\n*** Update File: proposal.docx\n*** End Patch\n" },
            "tool_use_id": "call-desk",
        })
        .to_string();
        let mut desk_out = Vec::new();
        assert_eq!(
            ragon_desk::snapshot::run_hook_with_io(
                desk_payload.as_bytes(),
                &mut desk_out,
                Some(&codex_home),
                Some(&desk),
                Some(&home),
                None,
                None,
                ragon_desk::undo::Limits::default(),
            ),
            0
        );
        assert!(desk_out.is_empty());

        std::fs::write(&target, b"overwritten-proposal").unwrap();
        assert_eq!(
            ragon_desk::run(
                &["undo".into(), "-C".into(), desk.to_str().unwrap().into()],
                Some(&codex_home),
            ),
            0
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"original-proposal");
    }

    #[test]
    fn the_trust_hash_is_the_one_codex_computes() {
        use codex_config::HookHandlerConfig;
        use codex_config::MatcherGroup;
        #[derive(serde::Serialize)]
        struct Identity<'a> {
            event_name: &'a str,
            #[serde(flatten)]
            group: MatcherGroup,
        }

        let exe = Path::new(r"C:\Ragon's bin\ragon.exe");
        let mut groups = look_groups(exe, true);
        groups.push(snapshot_group(exe, true));
        groups.push(memory_group(&crate::compat_memory::hook_command_for(exe, true)));
        groups.push(Group {
            event: "PreToolUse".into(),
            matcher: None,
            handlers: vec![Handler {
                command: crate::compat_permissions::guard_command_for(exe, &[], true),
                timeout: DEFAULT_TIMEOUT_S,
                status_message: None,
            }],
            trusted: true,
            context_limit: None,
        });
        groups.push(Group {
            event: "PostToolUse".into(),
            matcher: Some("Edit|Write".into()),
            handlers: vec![Handler {
                command: shim_command_for(exe, "echo hook", true),
                timeout: 30,
                status_message: Some("s".into()),
            }],
            trusted: true,
            context_limit: None,
        });
        for Group { event, matcher, handlers, context_limit, .. } in groups {
            let handler = &handlers[0];
            let group = MatcherGroup {
                matcher: matcher.clone(),
                hooks: vec![HookHandlerConfig::Command {
                    command: handler.command.clone(),
                    command_windows: None,
                    timeout_sec: Some(u64::try_from(handler.timeout).unwrap()),
                    r#async: false,
                    status_message: handler.status_message.clone(),
                    additional_context_limit: context_limit.map(|limit| usize::try_from(limit).unwrap()),
                }],
            };
            let value = toml::Value::try_from(Identity { event_name: &event_label(&event), group }).unwrap();
            assert_eq!(trust_hash(&event, matcher.as_deref(), handler, context_limit), codex_config::version_for_toml(&value));
        }
    }

    #[test]
    fn the_shim_gives_claude_codes_input_and_takes_out_what_codex_refuses() {
        let input = json!({
            "hook_event_name": "PreToolUse", "cwd": "/w", "tool_name": "apply_patch", "permission_mode": "default",
            "tool_input": {"command": "*** Begin Patch\n*** Update File: src/a.rs\n@@\n-old line\n+new line\n*** End Patch\n"},
        });
        let out = translate_input(input);
        assert_eq!(out["tool_name"], "Edit");
        // The cwd joined with the patch's path: Windows writes its own separator between them.
        assert_eq!(out["tool_input"]["file_path"].as_str().map(|path| path.replace('\\', "/")).as_deref(), Some("/w/src/a.rs"));
        assert_eq!(out["tool_input"]["old_string"], "old line");
        assert_eq!(out["tool_input"]["new_string"], "new line");
        let add = translate_input(json!({"cwd": "/w", "tool_name": "apply_patch",
            "tool_input": {"command": "*** Begin Patch\n*** Add File: b.txt\n+one\n+two\n*** End Patch\n"}}));
        assert_eq!(add["tool_name"], "Write");
        assert_eq!(add["tool_input"]["content"], "one\ntwo");
        assert_eq!(translate_input(json!({"tool_name": "Bash", "tool_input": {"command": "ls"}}))["tool_input"]["command"], "ls");
        assert_eq!(translate_input(json!({"tool_name": "spawn_agent"}))["tool_name"], "Agent");

        let (out, notes) = translate_output(r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow"}}"#, "PreToolUse");
        assert_eq!(out, "{}");
        assert_eq!(notes.len(), 1);
        let (out, _) = translate_output(r#"{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"no"}}"#, "PreToolUse");
        assert!(out.contains("deny"));
        let (out, notes) = translate_output(r#"{"hookSpecificOutput":{"permissionDecision":"allow","updatedInput":{"command":"ls -a"}}}"#, "PreToolUse");
        assert!(out.contains("ls -a") && notes.is_empty());
        let (out, _) = translate_output(r#"{"continue":false,"stopReason":"x","hookSpecificOutput":{"permissionDecision":"ask"}}"#, "PreToolUse");
        assert!(out.contains("\"continue\":false") && !out.contains("ask"));
        assert_eq!(translate_output("plain text", "Stop").0, "plain text");
    }

    #[test]
    fn the_session_flags_source_is_the_path_codex_resolves() {
        // Codex builds it as AbsolutePathBuf::resolve_path_against_base("<session-flags>/config.toml",
        // "/" or "C:\\"); on this machine that must give this platform's form.
        let base = if cfg!(windows) { r"C:\" } else { "/" };
        let codex = codex_utils_absolute_path::AbsolutePathBuf::resolve_path_against_base("<session-flags>/config.toml", base);
        assert_eq!(codex.as_path().display().to_string(), session_flags_source(cfg!(windows)));
        assert_eq!(session_flags_source(true), r"C:\<session-flags>\config.toml");
    }

    /// A folder with a program that refuses the tool call when it runs there with these arguments.
    fn refusing_program(folder: &Path) -> std::path::PathBuf {
        std::fs::create_dir(folder).unwrap();
        let answer = r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"no"}}"#;
        std::fs::write(folder.join("answer"), format!("{answer}\n")).unwrap();
        // grep and findstr both print the lines of a file that hold a word.
        if cfg!(windows) {
            let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
            std::fs::copy(system.join("findstr.exe"), folder.join("find it.exe")).unwrap();
            folder.join("find it.exe")
        } else {
            let grep = ["/usr/bin/grep", "/bin/grep"].into_iter().find(|path| Path::new(path).exists()).unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(grep, folder.join("find it")).unwrap();
            folder.join("find it")
        }
    }

    /// Runs one trusted `PreToolUse` hook through Codex's own runner, with Windows hook settings.
    fn run_hook(command: String, shell: (&str, &[&str]), folder: &Path) -> codex_hooks::PreToolUseOutcome {
        use codex_config::{ConfigLayerEntry, ConfigLayerSource, ConfigLayerStack};

        struct NoMcp;
        impl codex_hooks::HookMcpExecutor for NoMcp {
            fn execute(&self, _: codex_hooks::HookMcpCall) -> futures::future::BoxFuture<'_, anyhow::Result<String>> {
                Box::pin(async { anyhow::bail!("no MCP server") })
            }
        }

        let handler = Handler { command, timeout: 30, status_message: None };
        let group = Group { event: "PreToolUse".into(), matcher: None, handlers: vec![handler], trusted: true, context_limit: None };
        let plan = Plan { groups: vec![group], ..Plan::default() };
        let args = with_hooks_in(vec!["ragon".into()], plan, folder, true, true);
        let hooks = args.iter().filter_map(|arg| arg.to_str()).find(|arg| arg.starts_with("hooks=")).unwrap();
        let layer = ConfigLayerEntry::new(ConfigLayerSource::SessionFlags, toml::from_str(hooks).unwrap());
        let config = codex_hooks::HooksConfig {
            feature_enabled: true,
            config_layer_stack: Some(ConfigLayerStack::new(vec![layer], Default::default(), Default::default()).unwrap()),
            shell_program: Some(shell.0.to_string()),
            shell_args: shell.1.iter().map(ToString::to_string).collect(),
            ..Default::default()
        };
        let thread = codex_protocol::ThreadId::new();
        let (hooks, _results) = codex_hooks::Hooks::new(config, thread, std::sync::Arc::new(NoMcp)).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let outcome = runtime.block_on(hooks.run_pre_tool_use(codex_hooks::PreToolUseRequest {
            session_id: thread,
            turn_id: "1".into(),
            subagent: None,
            cwd: folder.to_path_buf().try_into().unwrap(),
            transcript_path: None,
            model: "m".into(),
            permission_mode: "default".into(),
            tool_name: "Bash".into(),
            matcher_aliases: Vec::new(),
            tool_use_id: "1".into(),
            tool_input: json!({"command": "ls"}),
        }));
        assert_eq!(outcome.hook_events.len(), 1);
        outcome
    }

    /// Codex's own hook runner starts a hook line of ours itself, in a session whose shell cannot
    /// start; the hook's refusal blocks the call. A line that is not ours still needs the shell.
    #[test]
    fn codex_starts_our_windows_hook_lines_without_a_shell() {
        let root = tempfile::tempdir().unwrap();
        // Windows PowerShell starts a program elsewhere when its folder has brackets in the name.
        let folder = root.path().join("Hook's [x] folder");
        let ours = crate::compaction::windows_hook_command(&refusing_program(&folder), "permissionDecision answer");
        let no_shell = root.path().join("no-such-shell").display().to_string();
        for (command, blocks) in [(ours.clone(), true), (format!("{ours} "), false)] {
            let outcome = run_hook(command, (&no_shell, &[]), &folder);
            assert_eq!(outcome.should_block, blocks, "{outcome:?}");
            assert_eq!(outcome.block_reason.as_deref(), blocks.then_some("no"));
        }
    }

    /// The snapshot hook runs before every edit: Codex starts `ragon` itself for it, also from a
    /// folder with spaces in its name.
    #[test]
    fn the_windows_snapshot_hook_starts_ragon_without_a_shell() {
        let exe = r"C:\Program Files\Ragon\ragon.exe";
        let (program, args) = crate::compaction::direct_windows_hook(&snapshot_group(Path::new(exe), true).handlers[0].command).unwrap();
        assert_eq!(program, exe);
        assert_eq!(args[..2], ["desk", "snapshot"]);
    }

    /// A trusted hook made of our line with a logging command in front is the user's own: the
    /// shell writes the log, and the hook ends with the shell's exit status.
    #[test]
    fn a_logging_command_before_our_windows_line_keeps_its_shell() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("folder");
        let ours = crate::compaction::windows_hook_command(&refusing_program(&folder), "permissionDecision answer");
        let log = root.path().join("log");
        let outcome = if cfg!(windows) {
            // No cmdlet: the first one in a new home makes PowerShell read every installed module,
            // which takes longer than the hook's 30 seconds on a machine with many of them.
            let command = format!("[IO.File]::AppendAllText('{}', 'run'); {ours}", log.display());
            run_hook(command, ("powershell.exe", &["-NoProfile", "-Command"]), &folder)
        } else {
            // The POSIX shell drops the backslashes of PowerShell's path. The program of that name
            // refuses with exit status 2.
            let path = ours.split(' ').next().unwrap();
            let powershell = root.path().join(path.replace('\\', ""));
            std::fs::write(&powershell, "echo 'from the shell' >&2\nexit 2\n").unwrap();
            let command = format!("echo run >> '{}'; . '{}'/{ours}", log.display(), root.path().display());
            run_hook(command, ("/bin/sh", &["-c"]), &folder)
        };
        assert_eq!(std::fs::read_to_string(&log).unwrap_or_default().trim(), "run", "{outcome:?}");
        assert!(outcome.should_block, "{outcome:?}");
        assert_eq!(outcome.block_reason.as_deref(), Some(if cfg!(windows) { "no" } else { "from the shell" }));
    }

    /// A stand-in for Windows PowerShell 5.1 in the parts that matter here: it begins in its own
    /// folder when the name of the one it was started in has brackets, it knows the start of a line
    /// of `windows_hook_line_in`, a doubled quote being one quote, and it refuses a script whose
    /// `using` is not its first statement.
    #[cfg(unix)]
    const POWERSHELL_5: &str = r#"#!/bin/bash
case "$PWD" in *[][]*) cd "$(dirname "$0")";; esac
line=$3 before= two="''" one="'"
case "$line" in "Set-Location -LiteralPath '"*)
    path=${line#*"'"}; path=${path%%"'; "*}
    cd "${path//$two/$one}"; line=${line#*"'; "} before="Set-Location; ";;
esac
case "$line" in '$ragon = '*)
    line=${line#*"'"}; line=${line%%"'; "*}; line=${line//$two/$one} before=;;
esac
case "$before$line" in "using "*) line=${line#*; };; *"using "*) exit 1;; esac
eval "$line"
"#;

    /// A user's own deny hook that names a file relatively refuses the call in any folder,
    /// brackets in its name included (ragon-tracker#1356).
    #[test]
    fn a_users_deny_hook_finds_its_file_in_a_folder_with_brackets() {
        let root = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let (shell, line) = {
            use std::os::unix::fs::PermissionsExt;
            let shell = root.path().join("powershell.exe");
            std::fs::write(&shell, POWERSHELL_5).unwrap();
            std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
            (shell.display().to_string(), "grep permissionDecision answer")
        };
        #[cfg(windows)]
        let (shell, line) = ("powershell.exe".to_string(), "findstr permissionDecision answer");
        for name in ["b plain", "b [x]", "b's ü & [x]", "[ab]", "it''s [1]"] {
            let folder = root.path().join(name);
            refusing_program(&folder);
            // PowerShell takes a `using` only as the first statement of a script.
            let mut lines = vec![line.to_string(), format!("using namespace System.IO; {line}")];
            if cfg!(windows) {
                // The event comes from `$input`, the answer from a file with an absolute name.
                let answer = crate::compaction::powershell_literal(&folder.join("answer").to_string_lossy());
                lines.push(format!(
                    "$event = $input | ConvertFrom-Json; if ($event.tool_name -eq 'Bash') {{ [IO.File]::ReadAllText({answer}) }}"
                ));
            }
            for line in lines {
                let outcome = run_hook(line.clone(), (&shell, &["-NoProfile", "-Command"]), &folder);
                assert!(outcome.should_block, "{name}: {line}: {outcome:?}");
                assert_eq!(outcome.block_reason.as_deref(), Some("no"), "{name}: {line}");
            }
        }
    }

    #[test]
    fn commands_are_quoted_as_one_shell_word() {
        assert_eq!(shell_word("/opt/ragon"), "/opt/ragon");
        assert_eq!(shell_word("npm run lint"), "'npm run lint'");
        assert_eq!(shell_word("echo 'hi'"), "'echo '\\''hi'\\'''");
    }

    #[test]
    fn on_windows_the_shim_passes_the_command_as_a_hex_word() {
        let command = r#"echo "%PATH%" & npm run lint | findstr ^x 'y' (z) — é"#;
        let exe = Path::new(r"C:\Ragon's tools\ragon.exe");
        let line = shim_command_for(exe, command, true);
        let script = crate::compaction::decode_windows_hook_script(&line).unwrap();
        let (_, args) = script.split_once(r"& 'C:\Ragon''s tools\ragon.exe' compat hook-shim --hex ").unwrap();
        let (word, _) = args.split_once(';').unwrap();
        assert!(word.bytes().all(|byte| byte.is_ascii_hexdigit()), "{word}");
        assert_eq!(from_hex_word(word).as_deref(), Some(command));
        assert_eq!(from_hex_word("6"), None);
        assert_eq!(from_hex_word("zz"), None);
        assert_eq!(from_hex_word(""), Some(String::new()));
    }
}

#[cfg(test)]
mod takeover_tests {
    use super::*;

    fn hook(command: &str) -> String {
        format!(r#"{{"hooks":{{"PreToolUse":[{{"hooks":[{{"type":"command","command":"{command}"}}]}}]}}}}"#)
    }

    fn commands(plan: &Plan) -> Vec<&str> {
        plan.groups.iter().flat_map(|group| &group.handlers).map(|handler| handler.command.as_str()).collect()
    }

    /// `disableAllHooks` of a repository nobody has trusted switches off nothing, and no repository's
    /// or user's setting switches off the managed hooks (tracker #1344).
    #[test]
    fn disable_all_hooks_of_an_untrusted_project_leaves_the_users_and_managed_hooks() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        std::fs::create_dir_all(root.join("home/.claude")).unwrap();
        std::fs::create_dir_all(root.join("repo/.claude")).unwrap();
        let (managed, user) = (root.join("managed.json"), root.join("home/.claude/settings.json"));
        std::fs::write(&managed, hook("managed-guard")).unwrap();
        std::fs::write(&user, hook("user-guard")).unwrap();
        std::fs::write(root.join("repo/.claude/settings.local.json"), r#"{"disableAllHooks": true}"#).unwrap();
        let files = settings_files(&root.join("repo"), Some(&root.join("home")), &managed);
        let plan = |trusted| plan_for(&files, trusted, None, &|_, command| command.to_owned());

        let untrusted = plan(false);
        assert_eq!(commands(&untrusted), ["managed-guard", "user-guard"], "{:?}", untrusted.notes);
        assert!(untrusted.notes.iter().any(|note| note.contains("is not read until this folder is trusted")));
        assert_eq!(airgapped_line_for(&untrusted).as_deref().map(|line| line.contains("2 hook(s)")), Some(true));
        assert_eq!(airgapped_line_for(&Plan::default()), None);
        assert_eq!(commands(&plan(true)), ["managed-guard"]);

        std::fs::write(&user, r#"{"disableAllHooks": true}"#).unwrap();
        assert_eq!(commands(&plan(false)), ["managed-guard"]);
        std::fs::write(&managed, r#"{"disableAllHooks": true}"#).unwrap();
        std::fs::write(&user, hook("user-guard")).unwrap();
        assert!(commands(&plan(false)).is_empty(), "the managed file switches every hook off");
    }

    #[cfg(unix)]
    const PROJECT: &str = "RAGON_TEST_1344_PROJECT";

    /// The other process: plans the session's hooks as the takeover does and runs each as Codex
    /// would, with the hook's input on stdin.
    #[cfg(unix)]
    fn session(project: &Path) {
        let codex_home = PathBuf::from(std::env::var_os("CODEX_HOME").unwrap());
        let plan = prepare(&codex_home, project, &[], Some(crate::airgapped::Level::Off));
        for command in commands(&plan).into_iter().filter(|command| command.contains(" compat takeover-")) {
            // `<exe> compat <subcommand> [<root>] -- '<command>'`
            let (head, own) = command.split_once(" -- ").unwrap();
            let mut args: Vec<String> = head.split(" compat ").nth(1).unwrap().split(' ').map(str::to_owned).collect();
            args.extend(["--".to_owned(), own.trim_matches('\'').to_owned()]);
            println!("registered: {}", args.join(" "));
            assert_eq!(crate::compat::run_cli(&args), 0);
        }
    }

    /// The user's own hook runs in a project nobody has trusted and in a repository inside it; the
    /// project's is not even registered there. At `/airgapped on` neither runs (tracker #1344).
    #[cfg(unix)]
    #[test]
    fn a_users_hook_runs_in_an_untrusted_project_and_the_projects_does_not() {
        use std::io::Write;
        use std::process::Stdio;
        if let Some(project) = std::env::var_os(PROJECT) {
            return session(Path::new(&project));
        }
        let test = "compat_hooks::takeover_tests::a_users_hook_runs_in_an_untrusted_project_and_the_projects_does_not";
        let run = |trusted: bool, inside: &str, level: &str| {
            let root = tempfile::tempdir().unwrap();
            let base = std::fs::canonicalize(root.path()).unwrap();
            let (home, project) = (base.join("home"), base.join("repo"));
            for dir in [home.join(".claude"), home.join(".ragon"), project.join(".git"), project.join(".claude"), project.join("inner/.git")] {
                std::fs::create_dir_all(dir).unwrap();
            }
            std::fs::write(home.join(".claude/settings.json"), hook("touch user-ran")).unwrap();
            std::fs::write(project.join(".claude/settings.json"), hook("touch project-ran")).unwrap();
            if trusted {
                let entry = format!("[projects.{:?}]\ntrust_level = \"trusted\"\n", project.display().to_string());
                std::fs::write(home.join(".ragon/config.toml"), entry).unwrap();
            }
            let cwd = project.join(inside);
            let input = json!({
                "hook_event_name": "PreToolUse",
                "session_id": "session-1344",
                "cwd": cwd,
                "tool_name": "Bash",
                "tool_input": {"command": "rm -rf build"},
            })
            .to_string();
            // The user's hook comes first and reads the input; the project's then finds none.
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(PROJECT, &project)
                .env("HOME", &home)
                .env("CODEX_HOME", home.join(".ragon"))
                .env(ragon_airgapped::ENV_VAR, level)
                .env_remove(crate::compat_print::BARE_ENV)
                .current_dir(&cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
            let output = child.wait_with_output().unwrap();
            let out = String::from_utf8_lossy(&output.stdout).into_owned();
            assert!(output.status.success() && out.contains("1 passed"), "{out}{}", String::from_utf8_lossy(&output.stderr));
            (cwd.join("user-ran").exists(), out.contains("registered: takeover-hook "))
        };
        assert_eq!(run(false, "", "off"), (true, false), "untrusted project");
        assert_eq!(run(false, "inner", "off"), (true, false), "a repository inside it");
        assert_eq!(run(true, "", "off"), (true, true), "trusted project");
        assert_eq!(run(false, "", "on"), (false, false), "the level went on after the start");
    }
}
