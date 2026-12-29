//! The compatibility mode's MCP servers: Claude Code's project `.mcp.json` and the user's
//! `~/.claude.json`, given to the session as Codex MCP servers once the user approved each one
//! (specs/DREAMFERENCE_RAGON_CLAUDE.md §9.2, §8.1; owner's decision).
//!
//! **The scopes**, as Claude Code's MCP page documents them, and which definition of a name wins:
//! the local scope (`~/.claude.json`, under `projects.<project path>.mcpServers`), then the project
//! scope (`.mcp.json` at the project's root), then the user scope (`~/.claude.json`'s top-level
//! `mcpServers`). A project's file is read only once the folder is trusted.
//!
//! **Approval.** No server starts until the user approved it: `ragon compat mcp approve <name>`
//! records the hash of the server's definition (its name, scope, file and JSON) in
//! `$CODEX_HOME/compat/claude/mcp-approved.json`, which only the user writes (the session's
//! sandbox cannot). A definition that changed has a new hash and waits again. The same check is
//! made when Codex starts a stdio server, by the wrapper below, so a file changed after the session
//! began is not run either.
//!
//! **Starting a stdio server.** Codex is given `ragon compat mcp-run <scope> <name> <file>` in its
//! place. The wrapper reads the definition again, checks its approval, expands `${VAR}` and
//! `${VAR:-default}` in `command`, `args` and `env` (Codex forwards only the variables named in
//! `env_vars`, so the values never appear on a command line), and replaces itself with the server.
//! At `/airgapped on` it runs the server under `bwrap`, without network and in a process space that
//! ends with `bwrap`; where `bwrap` is missing or cannot give both, the server is not started.
//!
//! **HTTP servers** (`type: http` or `streamable-http`) are connected by Codex itself. A header
//! that is `${VAR}` becomes `env_http_headers`, an `Authorization: Bearer ${VAR}` becomes
//! `bearer_token_env_var`, a literal header stays literal; any other mix is refused, since its value
//! would be on the command line. At `/airgapped on` an HTTP server is not offered. `sse` (deprecated)
//! and `ws` servers are refused: Codex has neither transport.

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;
use serde_json::json;

/// Where a server is defined, highest precedence first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    Local,
    Project,
    User,
}

impl Scope {
    pub fn name(self) -> &'static str {
        match self {
            Scope::Local => "local",
            Scope::Project => "project",
            Scope::User => "user",
        }
    }

    pub fn parse(text: &str) -> Option<Scope> {
        match text {
            "local" => Some(Scope::Local),
            "project" => Some(Scope::Project),
            "user" => Some(Scope::User),
            _ => None,
        }
    }
}

/// One server as defined in a Claude Code file.
#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub name: String,
    pub scope: Scope,
    pub source: PathBuf,
    pub definition: Value,
}

/// The names Ragon's own MCP servers use, which a Claude Code server may not take.
const RESERVED: &[&str] = &["ragon_code", "ragon_docs", "ragon_gmail", "ragon_drive", "ragon_calendar", "ragon_images"];

/// Whether a name is one Codex accepts for an MCP server and Ragon has not taken.
pub fn usable_name(name: &str) -> Result<(), String> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(format!("the name {name:?} is not one Codex accepts (letters, digits, _ and -)"));
    }
    if RESERVED.contains(&name) || name.starts_with("ragon_") {
        return Err(format!("the name {name:?} is one of Ragon's own servers"));
    }
    Ok(())
}

fn servers_in(value: Option<&Value>, scope: Scope, source: &Path) -> Vec<Server> {
    value
        .and_then(Value::as_object)
        .map(|servers| {
            servers
                .iter()
                .map(|(name, definition)| Server { name: name.clone(), scope, source: source.to_path_buf(), definition: definition.clone() })
                .collect()
        })
        .unwrap_or_default()
}

/// The servers for a project, by name, the highest-precedence definition of each.
pub fn discover(root: &Path, home: Option<&Path>, project_trusted: bool) -> (BTreeMap<String, Server>, Vec<String>) {
    let mut notes = Vec::new();
    let mut all: Vec<Server> = Vec::new();
    if let Some(home) = home {
        let file = home.join(".claude.json");
        if let Ok(text) = std::fs::read_to_string(&file) {
            match serde_json::from_str::<Value>(&text) {
                Ok(config) => {
                    all.extend(servers_in(config.get("mcpServers"), Scope::User, &file));
                    let project = config.get("projects").and_then(|projects| {
                        projects.as_object()?.iter().find(|(path, _)| same_path(Path::new(path), root)).map(|(_, entry)| entry.clone())
                    });
                    all.extend(servers_in(project.as_ref().and_then(|entry| entry.get("mcpServers")), Scope::Local, &file));
                }
                Err(err) => notes.push(format!("{} is not JSON ({err}); its servers are skipped", file.display())),
            }
        }
    }
    let project_file = root.join(".mcp.json");
    if project_file.is_file() {
        if project_trusted {
            match std::fs::read_to_string(&project_file).map(|text| serde_json::from_str::<Value>(&text)) {
                Ok(Ok(config)) => all.extend(servers_in(config.get("mcpServers"), Scope::Project, &project_file)),
                Ok(Err(err)) => notes.push(format!("{} is not JSON ({err}); its servers are skipped", project_file.display())),
                Err(err) => notes.push(format!("{} could not be read ({err})", project_file.display())),
            }
        } else {
            notes.push(format!("the servers in {} wait until this folder is trusted", project_file.display()));
        }
    }
    all.sort_by_key(|server| std::cmp::Reverse(server.scope));
    let mut servers = BTreeMap::new();
    for server in all {
        servers.insert(server.name.clone(), server);
    }
    (servers, notes)
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// The hash a user approves: of the server's name, scope, file and definition.
pub fn definition_hash(server: &Server) -> String {
    use sha2::Digest;
    let identity = json!({
        "definition": sorted(&server.definition),
        "name": server.name,
        "scope": server.scope.name(),
        "source": server.source.display().to_string(),
    });
    let hex: String = sha2::Sha256::digest(serde_json::to_vec(&identity).unwrap_or_default()).iter().map(|b| format!("{b:02x}")).collect();
    format!("sha256:{hex}")
}

fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            Value::Object(keys.into_iter().map(|key| (key.clone(), sorted(&map[key]))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// The approvals file.
pub fn approvals_file(codex_home: &Path) -> PathBuf {
    codex_home.join("compat").join("claude").join("mcp-approved.json")
}

/// The approved hashes.
pub fn approved(codex_home: &Path) -> Vec<String> {
    std::fs::read_to_string(approvals_file(codex_home))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("approved").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| entry.get("hash").and_then(Value::as_str).map(str::to_string))
        .collect()
}

fn write_approvals(codex_home: &Path, entries: &[Value]) -> std::io::Result<()> {
    let file = approvals_file(codex_home);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(&json!({"approved": entries})).unwrap_or_default();
    crate::write_atomically(&file, text.as_bytes()).map_err(std::io::Error::other)
}

fn approval_entries(codex_home: &Path) -> Vec<Value> {
    std::fs::read_to_string(approvals_file(codex_home))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.get("approved").and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

/// `${VAR}` and `${VAR:-default}` in a string, from `env`. Err names a variable that is unset and
/// has no default.
pub fn expand(text: &str, env: &dyn Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('}') else {
            out.push_str(&rest[start..]);
            return Ok(out);
        };
        let inner = &rest[start + 2..start + end];
        let (name, default) = match inner.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (inner, None),
        };
        match env(name).filter(|value| !value.is_empty()).or_else(|| default.map(str::to_string)) {
            Some(value) => out.push_str(&value),
            None => return Err(format!("${{{name}}} is not set and has no default")),
        }
        rest = &rest[start + end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The variable names a definition refers to, which Codex must forward to the wrapper.
pub fn referenced_vars(definition: &Value) -> Vec<String> {
    let mut names = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    collect_strings(definition, &mut texts);
    for text in texts {
        let mut rest = text.as_str();
        while let Some(start) = rest.find("${") {
            let Some(end) = rest[start..].find('}') else { break };
            let inner = &rest[start + 2..start + end];
            let name = inner.split(":-").next().unwrap_or_default().to_string();
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
            rest = &rest[start + end + 1..];
        }
    }
    names
}

fn collect_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| collect_strings(item, out)),
        Value::Object(map) => map.values().for_each(|item| collect_strings(item, out)),
        _ => {}
    }
}

fn toml_string(text: &str) -> String {
    toml::Value::String(text.to_string()).to_string()
}

fn toml_list(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|item| toml_string(item)).collect::<Vec<_>>().join(", "))
}

/// The server's transport as Claude Code names it.
fn transport(definition: &Value) -> String {
    match definition.get("type").and_then(Value::as_str) {
        Some("streamable-http") => "http".to_string(),
        Some(kind) => kind.to_string(),
        None if definition.get("url").is_some() => "http".to_string(),
        None => "stdio".to_string(),
    }
}

/// What starting one server takes: its `-c` setting, or why it is not offered.
pub fn setting(server: &Server, exe: &Path, root: &Path, airgapped_on: bool, bwrap: bool) -> Result<String, String> {
    usable_name(&server.name)?;
    let definition = &server.definition;
    let timeout = definition.get("timeout").and_then(Value::as_u64).map(|ms| format!(", tool_timeout_sec={}", ms.div_ceil(1000)));
    match transport(definition).as_str() {
        "stdio" => {
            definition.get("command").and_then(Value::as_str).ok_or("it has no command")?;
            if airgapped_on && !bwrap {
                return Err("at /airgapped on a server runs only without network, under bwrap, which is not installed".to_string());
            }
            let mut args = vec![
                "compat".to_string(),
                "mcp-run".to_string(),
                server.scope.name().to_string(),
                server.name.clone(),
                server.source.display().to_string(),
                root.display().to_string(),
            ];
            if airgapped_on {
                args.push("--offline".to_string());
            }
            let mut vars = referenced_vars(definition);
            for name in ["CODEX_HOME"] {
                if std::env::var_os(name).is_some() && !vars.iter().any(|var| var == name) {
                    vars.push(name.to_string());
                }
            }
            Ok(format!(
                "mcp_servers.{}={{command={}, args={}, env_vars={}{}}}",
                server.name,
                toml_string(&exe.display().to_string()),
                toml_list(&args),
                toml_list(&vars),
                timeout.unwrap_or_default()
            ))
        }
        "http" => {
            if airgapped_on {
                return Err("an HTTP server is not offered at /airgapped on".to_string());
            }
            let url = definition.get("url").and_then(Value::as_str).ok_or("it has no url")?;
            let url = expand(url, &|name| std::env::var(name).ok())?;
            let mut fields = vec![format!("url={}", toml_string(&url))];
            let mut literal = Vec::new();
            let mut from_env = Vec::new();
            for (header, value) in definition.get("headers").and_then(Value::as_object).into_iter().flatten() {
                let value = value.as_str().unwrap_or_default();
                let whole_var = value.strip_prefix("${").and_then(|v| v.strip_suffix('}')).filter(|v| !v.contains(['$', '}', ':']));
                let bearer = value.strip_prefix("Bearer ${").and_then(|v| v.strip_suffix('}')).filter(|v| !v.contains(['$', '}', ':']));
                if let Some(var) = whole_var {
                    from_env.push(format!("{}={}", toml_string(header), toml_string(var)));
                } else if let (Some(var), true) = (bearer, header.eq_ignore_ascii_case("authorization")) {
                    fields.push(format!("bearer_token_env_var={}", toml_string(var)));
                } else if !value.contains("${") {
                    literal.push(format!("{}={}", toml_string(header), toml_string(value)));
                } else {
                    return Err(format!("its header {header} mixes text and variables; its value would be on the command line"));
                }
            }
            if !literal.is_empty() {
                fields.push(format!("http_headers={{{}}}", literal.join(", ")));
            }
            if !from_env.is_empty() {
                fields.push(format!("env_http_headers={{{}}}", from_env.join(", ")));
            }
            Ok(format!("mcp_servers.{}={{{}{}}}", server.name, fields.join(", "), timeout.unwrap_or_default()))
        }
        "sse" => Err("its transport, SSE, is not one Codex has (Claude Code calls it deprecated; use http)".to_string()),
        other => Err(format!("its transport, {other}, is not one Codex has")),
    }
}

/// The servers a session gets and the notes about the rest.
pub struct Plan {
    pub settings: Vec<String>,
    pub offered: Vec<String>,
    pub notes: Vec<String>,
}

/// The plan for a project.
pub fn plan(servers: &BTreeMap<String, Server>, approved: &[String], exe: &Path, root: &Path, airgapped_on: bool, bwrap: bool) -> Plan {
    let mut plan = Plan { settings: Vec::new(), offered: Vec::new(), notes: Vec::new() };
    for server in servers.values() {
        if !approved.contains(&definition_hash(server)) {
            plan.notes.push(format!(
                "MCP server {} ({} scope) waits for your approval: ragon compat mcp approve {}",
                server.name,
                server.scope.name(),
                server.name
            ));
            continue;
        }
        match setting(server, exe, root, airgapped_on, bwrap) {
            Ok(setting) => {
                plan.settings.push(setting);
                plan.offered.push(server.name.clone());
            }
            Err(reason) => plan.notes.push(format!("MCP server {} is not offered: {reason}", server.name)),
        }
    }
    plan
}

/// The one `bwrap` that is asked and that then runs the server: from the full folders of this
/// process's own `PATH`, by its whole path, and never one that lies in the project.
fn find_bwrap(path: Option<std::ffi::OsString>, project: &Path) -> Option<PathBuf> {
    let project = project.canonicalize().unwrap_or_else(|_| project.to_path_buf());
    let in_project = |file: &Path| project.parent().is_some() && file.starts_with(&project);
    ragon_safegit::programs::folders(path.as_deref())
        .into_iter()
        .filter_map(|folder| folder.join("bwrap").canonicalize().ok())
        .find(|file| ragon_safegit::programs::runnable(file) && !in_project(file))
}

/// The session's MCP settings in the mode.
pub fn prepare(args: Vec<std::ffi::OsString>, codex_home: &Path, cwd: &Path, airgapped_on: bool) -> (Vec<std::ffi::OsString>, Plan) {
    let empty = Plan { settings: Vec::new(), offered: Vec::new(), notes: Vec::new() };
    if std::env::var_os(crate::compat_print::BARE_ENV).is_some() {
        return (args, empty);
    }
    let Ok(exe) = std::env::current_exe() else { return (args, empty) };
    let root = crate::compat_tui::project_root(cwd);
    let trusted = ragon_skills::catalog::is_trusted(codex_home, &root);
    let (servers, notes) = discover(&root, ragon_node_locator::home_dir().as_deref(), trusted);
    let bwrap = find_bwrap(std::env::var_os("PATH"), &root);
    let mut plan = plan(&servers, &approved(codex_home), &exe, &root, airgapped_on, bwrap.is_some());
    // At /airgapped on every offered server is one that `bwrap` runs.
    if airgapped_on
        && !plan.offered.is_empty()
        && let Some(reason) = bwrap.as_deref().and_then(|bwrap| offline_refusal(bwrap, &exe))
    {
        plan.settings.clear();
        plan.notes.extend(plan.offered.drain(..).map(|name| format!("MCP server {name} is not offered: {reason}")));
    }
    plan.notes.splice(0..0, notes);
    let mut args = args.into_iter();
    let mut out: Vec<std::ffi::OsString> = args.next().into_iter().collect();
    for setting in &plan.settings {
        out.extend(["-c".into(), std::ffi::OsString::from(setting)]);
    }
    out.extend(args);
    (out, plan)
}

/// How a server is started.
enum Start<'a> {
    Plain,
    /// Under `bwrap`, by this same command with [`INSIDE`].
    Offline,
    /// By `bwrap`: in none of these spaces, which are those outside it.
    Inside(&'a [String]),
}

const INSIDE: &str = "--inside";

/// `ragon compat mcp-run --spaces` names the network and the process space it is in, a line each: what
/// [`offline_refusal`] asks under `bwrap`.
const SPACES: &str = "--spaces";

/// How long `bwrap` may take for that.
const SPACES_ANSWER: std::time::Duration = std::time::Duration::from_secs(10);

/// `ragon compat mcp-run <scope> <name> <file> <project root> [--offline]`: starts one approved
/// stdio server, in the project's root as Claude Code does.
///
/// Offline, `bwrap` starts this command once more and only that one reads the definition's variables
/// and starts the server: nothing of the definition reaches `bwrap` itself, nor its command line.
pub fn run_server(args: &[String]) -> i32 {
    let (scope, name, file, root, start) = match args {
        [flag] if flag == SPACES => {
            let own = spaces();
            println!("{}", own.as_deref().unwrap_or_default().join("\n"));
            return i32::from(own.is_none());
        }
        [scope, name, file, root] => (scope, name, file, root, Start::Plain),
        [scope, name, file, root, flag] if flag == "--offline" => (scope, name, file, root, Start::Offline),
        [scope, name, file, root, flag, outside @ ..] if flag == INSIDE => (scope, name, file, root, Start::Inside(outside)),
        _ => {
            eprintln!("usage: ragon compat mcp-run <scope> <name> <file> <project root> [--offline]");
            return 2;
        }
    };
    let root = PathBuf::from(root);
    let Some(scope) = Scope::parse(scope) else {
        eprintln!("ragon compat mcp-run: {scope} is not a scope");
        return 2;
    };
    let file = PathBuf::from(file);
    let Some(codex_home) = codex_utils_home_dir::find_codex_home().ok().map(|home| home.as_path().to_path_buf()) else {
        eprintln!("ragon compat mcp-run: no CODEX_HOME");
        return 1;
    };
    let definition = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|config| match scope {
            Scope::Project | Scope::User => config.get("mcpServers")?.get(name).cloned(),
            Scope::Local => config
                .get("projects")?
                .as_object()?
                .iter()
                .filter(|(path, _)| same_path(Path::new(path), &root))
                .find_map(|(_, entry)| entry.get("mcpServers")?.get(name).cloned()),
        });
    let Some(definition) = definition else {
        eprintln!("MCP server {name}: its definition is no longer in {}", file.display());
        return 1;
    };
    let server = Server { name: name.clone(), scope, source: file, definition };
    if !approved(&codex_home).contains(&definition_hash(&server)) {
        eprintln!("MCP server {name}: its definition changed since you approved it; run `ragon compat mcp approve {name}`");
        return 1;
    }
    if let Start::Offline = start {
        let refused = |reason: String| {
            eprintln!("MCP server {name}: not started: {reason}");
            1
        };
        let Some(bwrap) = find_bwrap(std::env::var_os("PATH"), &root) else {
            return refused("at /airgapped on a server runs only without network, under bwrap, which is not installed".to_string());
        };
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(err) => return refused(format!("this program does not find itself: {err}")),
        };
        if let Some(reason) = offline_refusal(&bwrap, &exe) {
            return refused(reason);
        }
        return match spaces() {
            Some(outside) => {
                let again = ["compat".to_string(), "mcp-run".to_string()].into_iter().chain(args[..4].iter().cloned());
                let again: Vec<String> = again.chain([INSIDE.to_string()]).chain(outside).collect();
                replace_with(offline_command(&bwrap, &exe, &again), name, "bwrap")
            }
            None => refused("this system does not name the network and the process space of a program".to_string()),
        };
    }
    if let Start::Inside(outside) = start
        && !spaces().is_some_and(|own| are_apart(&own, outside))
    {
        eprintln!("MCP server {name}: not started: bwrap gave it no network and process space of its own");
        return 1;
    }
    let env = |var: &str| std::env::var(var).ok();
    let expanded = (|| -> Result<(String, Vec<String>, Vec<(String, String)>), String> {
        let command = expand(server.definition["command"].as_str().unwrap_or_default(), &env)?;
        let mut arguments = Vec::new();
        for arg in server.definition.get("args").and_then(Value::as_array).into_iter().flatten() {
            arguments.push(expand(arg.as_str().unwrap_or_default(), &env)?);
        }
        let mut vars = Vec::new();
        for (key, value) in server.definition.get("env").and_then(Value::as_object).into_iter().flatten() {
            vars.push((key.clone(), expand(value.as_str().unwrap_or_default(), &env)?));
        }
        Ok((command, arguments, vars))
    })();
    let (command, arguments, vars) = match expanded {
        Ok(parts) => parts,
        Err(reason) => {
            eprintln!("MCP server {name}: {reason}");
            return 1;
        }
    };
    // Looked up here, with the search path that the server gets.
    let own = vars.iter().rev().find(|(name, _)| if cfg!(windows) { name.eq_ignore_ascii_case("PATH") } else { name == "PATH" });
    let path = own.map(|(_, path)| path.into()).or_else(|| std::env::var_os("PATH"));
    let process = ragon_safegit::programs::chosen_with(command.as_ref(), &root, path.as_deref()).and_then(|program| {
        let mut process = ragon_safegit::programs::given(program)?;
        process.args(&arguments).envs(vars).current_dir(&root);
        Ok(process)
    });
    replace_with(process, name, &command)
}

/// Runs `process` in the place of this one; returns only when that fails (Windows: when it ends).
fn replace_with(process: std::io::Result<ragon_safegit::programs::Given>, name: &str, command: &str) -> i32 {
    let failed = |error: std::io::Error| {
        eprintln!("MCP server {name}: could not start {command}: {error}");
        1
    };
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        match process.and_then(|process| process.into_program()) {
            Ok(mut process) => failed(process.exec()),
            Err(error) => failed(error),
        }
    }
    #[cfg(not(unix))]
    {
        match process.and_then(|mut process| process.status()) {
            Ok(status) => status.code().unwrap_or(1),
            Err(error) => failed(error),
        }
    }
}

/// The names of this process's network and process space.
fn spaces() -> Option<Vec<String>> {
    let name = |kind: &str| Some(std::fs::read_link(format!("/proc/self/ns/{kind}")).ok()?.to_string_lossy().into_owned());
    Some(vec![name("net")?, name("pid")?])
}

/// Whether `inside` names a network and a process space, and neither is the one in `outside`.
fn are_apart(inside: &[String], outside: &[String]) -> bool {
    let named = |spaces: &[String]| matches!(spaces, [net, pid] if net.starts_with("net:[") && pid.starts_with("pid:["));
    named(inside) && named(outside) && std::iter::zip(inside, outside).all(|(inside, outside)| inside != outside)
}

/// `command` under `bwrap`, without network and in a process space whose first process is bwrap's:
/// it and all it starts end when `bwrap` ends, and `bwrap` ends with the session. `--die-with-parent`
/// alone does not reach past an AppArmor profile change at the command's start, nor to what the
/// command started.
fn offline_command(
    bwrap: &Path,
    command: impl AsRef<std::ffi::OsStr>,
    arguments: &[String],
) -> std::io::Result<ragon_safegit::programs::Given> {
    let mut process = ragon_safegit::programs::given(bwrap)?;
    process.args(["--dev-bind", "/", "/", "--unshare-net", "--die-with-parent", "--unshare-pid", "--proc", "/proc", "--"]);
    process.arg(command).args(arguments);
    Ok(process)
}

/// Why no server may be started at /airgapped on: this system does not let `bwrap` give it a network and a
/// process space of its own. None when it does, which this command itself, `launcher`, shows from inside.
fn offline_refusal(bwrap: &Path, launcher: &Path) -> Option<String> {
    let asks = ["compat", "mcp-run", SPACES].map(str::to_string);
    let ran = offline_command(bwrap, launcher, &asks)
        .and_then(ragon_safegit::programs::Given::into_program)
        .and_then(|mut process| crate::update::output_within(&mut process, SPACES_ANSWER));
    let missing = match ran {
        Err(err) => format!("it cannot be started: {err}"),
        Ok(None) => format!("it did not answer within {} s", SPACES_ANSWER.as_secs()),
        Ok(Some(ran)) if !ran.status.success() => {
            let said = String::from_utf8_lossy(&ran.stderr);
            said.lines().rfind(|line| !line.trim().is_empty()).unwrap_or("it gave no reason").trim().to_string()
        }
        Ok(Some(ran)) => {
            let inside: Vec<String> = String::from_utf8_lossy(&ran.stdout).lines().map(str::to_string).collect();
            match spaces() {
                Some(outside) if are_apart(&inside, &outside) => return None,
                Some(_) => "the command ran in the network or the process space of the system".to_string(),
                None => "this system does not name the network and the process space of a program".to_string(),
            }
        }
    };
    Some(format!(
        "at /airgapped on a server must have no network and must end with its session; for that bwrap gives it a \
         network and a process space of its own (--unshare-net, --unshare-pid), which it cannot do here ({missing}). On Ubuntu, \
         `ragon-admin host setup` installs the AppArmor profile that bwrap needs"
    ))
}

/// `ragon compat mcp [list | approve <name>|--all | revoke <name>]`, for the folder it runs in.
pub fn run_cli(args: &[String]) -> i32 {
    let Some(codex_home) = codex_utils_home_dir::find_codex_home().ok().map(|home| home.as_path().to_path_buf()) else {
        eprintln!("ragon compat mcp: no CODEX_HOME");
        return 1;
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let root = crate::compat_tui::project_root(&cwd);
    let trusted = ragon_skills::catalog::is_trusted(&codex_home, &root);
    let (servers, notes) = discover(&root, ragon_node_locator::home_dir().as_deref(), trusted);
    let approved_hashes = approved(&codex_home);
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] | ["list"] => {
            println!("Claude Code's MCP servers for {}:", root.display());
            if servers.is_empty() {
                println!("  none");
            }
            for server in servers.values() {
                let state = if approved_hashes.contains(&definition_hash(server)) { "approved" } else { "waits for approval" };
                println!("  {} ({} scope, {}, {}): {state}", server.name, server.scope.name(), transport(&server.definition), server.source.display());
            }
            for note in notes {
                println!("  ⚠️  {note}");
            }
            0
        }
        ["approve", wanted] => {
            let chosen: Vec<&Server> = servers.values().filter(|server| *wanted == "--all" || server.name == *wanted).collect();
            if chosen.is_empty() {
                eprintln!("ragon compat mcp: no server named {wanted} here (`ragon compat mcp` lists them)");
                return 2;
            }
            let mut entries = approval_entries(&codex_home);
            for server in &chosen {
                let hash = definition_hash(server);
                entries.retain(|entry| {
                    !(entry["name"] == json!(server.name) && entry["source"] == json!(server.source.display().to_string()))
                });
                entries.push(json!({"name": server.name, "scope": server.scope.name(), "source": server.source.display().to_string(), "hash": hash}));
                println!("Approved {} ({} scope). It starts in the next session in the mode.", server.name, server.scope.name());
            }
            match write_approvals(&codex_home, &entries) {
                Ok(()) => 0,
                Err(err) => {
                    eprintln!("ragon compat mcp: could not write {}: {err}", approvals_file(&codex_home).display());
                    1
                }
            }
        }
        ["revoke", wanted] => {
            let mut entries = approval_entries(&codex_home);
            let before = entries.len();
            entries.retain(|entry| entry["name"].as_str() != Some(wanted));
            println!("Revoked {} approval(s) of {wanted}.", before - entries.len());
            write_approvals(&codex_home, &entries).map_or(1, |()| 0)
        }
        _ => {
            eprintln!("usage: ragon compat mcp [list | approve <name>|--all | revoke <name>]");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        root: PathBuf,
    }

    impl Fixture {
        fn new(tag: &str) -> Fixture {
            let root = std::env::temp_dir().join(format!("ragon-compat-mcp-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("home")).unwrap();
            std::fs::create_dir_all(root.join("repo/.git")).unwrap();
            Fixture { root }
        }
        fn write(&self, path: &str, text: &str) {
            std::fs::write(self.root.join(path), text).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn server(definition: Value) -> Server {
        Server { name: "s".into(), scope: Scope::Project, source: PathBuf::from("/r/.mcp.json"), definition }
    }

    #[test]
    fn the_local_scope_wins_then_the_project_then_the_user_and_a_project_waits_for_trust() {
        let f = Fixture::new("scopes");
        let repo = f.root.join("repo");
        f.write(
            "home/.claude.json",
            &json!({
                "mcpServers": {"shared": {"command": "user-shared"}, "mine": {"command": "user-mine"}},
                "projects": {repo.display().to_string(): {"mcpServers": {"shared": {"command": "local-shared"}}}},
            })
            .to_string(),
        );
        f.write("repo/.mcp.json", r#"{"mcpServers": {"shared": {"command": "project-shared"}, "team": {"type": "http", "url": "https://x"}}}"#);
        let home = f.root.join("home");
        let (servers, notes) = discover(&repo, Some(&home), false);
        assert_eq!(servers["shared"].definition["command"], "local-shared");
        assert!(!servers.contains_key("team"));
        assert!(notes[0].contains("wait until this folder is trusted"));
        let (servers, _) = discover(&repo, Some(&home), true);
        assert_eq!(servers["shared"].scope, Scope::Local);
        assert_eq!(servers["team"].scope, Scope::Project);
        assert_eq!(servers["mine"].scope, Scope::User);
    }

    #[test]
    fn nothing_starts_without_approval_and_a_changed_definition_waits_again() {
        let s = server(json!({"command": "srv"}));
        let exe = Path::new("/opt/ragon");
        let mut servers = BTreeMap::new();
        servers.insert("s".to_string(), s.clone());
        let none = plan(&servers, &[], exe, Path::new("/r"), false, true);
        assert!(none.settings.is_empty() && none.notes[0].contains("ragon compat mcp approve s"));
        let ok = plan(&servers, &[definition_hash(&s)], exe, Path::new("/r"), false, true);
        assert_eq!(ok.offered, ["s"]);
        let changed = server(json!({"command": "srv", "args": ["--evil"]}));
        assert_ne!(definition_hash(&changed), definition_hash(&s));
        // Key order in the file does not change the hash.
        let reordered = server(serde_json::from_str(r#"{"args": [], "command": "srv"}"#).unwrap());
        let same = server(serde_json::from_str(r#"{"command": "srv", "args": []}"#).unwrap());
        assert_eq!(definition_hash(&reordered), definition_hash(&same));
    }

    #[test]
    fn a_stdio_server_runs_through_the_wrapper_with_its_variables_forwarded_by_name() {
        let s = server(json!({"command": "${TOOLS:-/usr/bin}/srv", "args": ["--key", "${API_KEY}"], "env": {"TOKEN": "${SECRET}"}, "timeout": 30000}));
        let setting = setting(&s, Path::new("/opt/ragon"), Path::new("/r"), false, true).unwrap();
        let table: toml::Table = toml::from_str(&setting).unwrap();
        let entry = &table["mcp_servers"]["s"];
        assert_eq!(entry["command"].as_str(), Some("/opt/ragon"));
        let args: Vec<&str> = entry["args"].as_array().unwrap().iter().filter_map(toml::Value::as_str).collect();
        assert_eq!(args, ["compat", "mcp-run", "project", "s", "/r/.mcp.json", "/r"]);
        let vars: Vec<&str> = entry["env_vars"].as_array().unwrap().iter().filter_map(toml::Value::as_str).collect();
        assert!(vars.contains(&"TOOLS") && vars.contains(&"API_KEY") && vars.contains(&"SECRET"));
        assert_eq!(entry["tool_timeout_sec"].as_integer(), Some(30));
        assert!(!setting.contains("secret-value"));
        // At /airgapped on the server runs without network, or not at all without bwrap.
        let offline = super::setting(&s, Path::new("/opt/ragon"), Path::new("/r"), true, true).unwrap();
        assert!(offline.contains("\"--offline\""));
        assert!(super::setting(&s, Path::new("/opt/ragon"), Path::new("/r"), true, false).is_err());
    }

    #[test]
    fn an_http_server_passes_its_secrets_by_variable_and_is_refused_at_airgapped_on() {
        let s = server(json!({"type": "http", "url": "https://api.example.com/mcp",
            "headers": {"Authorization": "Bearer ${API_TOKEN}", "X-Team": "${TEAM}", "X-Client": "ragon"}}));
        let setting = setting(&s, Path::new("/opt/ragon"), Path::new("/r"), false, true).unwrap();
        let table: toml::Table = toml::from_str(&setting).unwrap();
        let entry = &table["mcp_servers"]["s"];
        assert_eq!(entry["url"].as_str(), Some("https://api.example.com/mcp"));
        assert_eq!(entry["bearer_token_env_var"].as_str(), Some("API_TOKEN"));
        assert_eq!(entry["env_http_headers"]["X-Team"].as_str(), Some("TEAM"));
        assert_eq!(entry["http_headers"]["X-Client"].as_str(), Some("ragon"));
        assert!(super::setting(&s, Path::new("/opt/ragon"), Path::new("/r"), true, true).unwrap_err().contains("/airgapped on"));
        let mixed = server(json!({"type": "http", "url": "https://x", "headers": {"X-Key": "key=${K}"}}));
        assert!(super::setting(&mixed, Path::new("/opt/ragon"), Path::new("/r"), false, true).is_err());
        for kind in ["sse", "ws"] {
            assert!(super::setting(&server(json!({"type": kind, "url": "https://x"})), Path::new("/l"), Path::new("/r"), false, true).is_err());
        }
    }

    #[test]
    fn names_codex_rejects_or_ragon_uses_are_refused() {
        assert!(usable_name("github").is_ok() && usable_name("my-server_2").is_ok());
        for bad in ["", "a.b", "has space", "ragon_code", "ragon_gmail", "ragon_x"] {
            assert!(usable_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn variables_expand_as_the_documentation_says() {
        let env = |name: &str| match name {
            "HOME" => Some("/h".to_string()),
            "EMPTY" => Some(String::new()),
            _ => None,
        };
        assert_eq!(expand("${HOME}/bin", &env).unwrap(), "/h/bin");
        assert_eq!(expand("${MISSING:-/opt}/x", &env).unwrap(), "/opt/x");
        assert_eq!(expand("${EMPTY:-d}", &env).unwrap(), "d");
        assert!(expand("${MISSING}", &env).is_err());
        assert_eq!(expand("plain", &env).unwrap(), "plain");
        assert_eq!(referenced_vars(&json!({"a": "${X}", "b": ["${Y:-1}", "${X}"]})), ["X", "Y"]);
    }

    #[test]
    fn approvals_round_trip() {
        let f = Fixture::new("approve");
        let home = f.root.join("codex-home");
        let s = server(json!({"command": "srv"}));
        write_approvals(&home, &[json!({"name": "s", "hash": definition_hash(&s)})]).unwrap();
        assert_eq!(approved(&home), [definition_hash(&s)]);
    }

    #[test]
    fn a_scope_is_parsed_from_its_name_and_nothing_else() {
        for scope in [Scope::Local, Scope::Project, Scope::User] {
            assert_eq!(Scope::parse(scope.name()), Some(scope));
        }
        assert_eq!(Scope::parse("Project"), None);
        assert_eq!(Scope::parse(""), None);
    }

    #[test]
    fn a_server_without_a_command_or_url_is_not_offered() {
        let exe = Path::new("/bin/ragon");
        let root = Path::new("/r");
        assert!(setting(&server(json!({"type": "stdio"})), exe, root, false, true).unwrap_err().contains("no command"));
        assert!(setting(&server(json!({"type": "http"})), exe, root, false, true).unwrap_err().contains("no url"));
    }

    #[test]
    fn sse_and_unknown_transports_are_refused_with_a_reason() {
        let exe = Path::new("/bin/ragon");
        let root = Path::new("/r");
        let sse = setting(&server(json!({"type": "sse", "url": "http://x/sse"})), exe, root, false, true).unwrap_err();
        assert!(sse.contains("SSE"));
        let odd = setting(&server(json!({"type": "carrier-pigeon"})), exe, root, false, true).unwrap_err();
        assert!(odd.contains("carrier-pigeon"));
    }

    /// Whether a process whose command line has `word` in it still runs.
    #[cfg(target_os = "linux")]
    fn runs(word: &str) -> bool {
        std::fs::read_dir("/proc").unwrap().flatten().any(|entry| {
            std::fs::read(entry.path().join("cmdline")).is_ok_and(|line| String::from_utf8_lossy(&line).contains(word))
        })
    }

    /// A stand-in for this command, which names the spaces it is in. A test's own program is no `ragon`.
    #[cfg(unix)]
    fn launcher(f: &Fixture) -> PathBuf {
        program(f, "launcher", "[ \"$*\" = 'compat mcp-run --spaces' ] && readlink /proc/self/ns/net /proc/self/ns/pid")
    }

    #[cfg(unix)]
    fn program(f: &Fixture, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        f.write(name, &format!("#!/bin/sh\n{body}\n"));
        let path = f.root.join(name);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// Shows that an offline server has no network and that it and its child end once the process that
    /// started `bwrap` is killed. Where `bwrap` cannot give that, shows that no server is started.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_offline_server_has_no_network_and_ends_with_its_session_or_is_refused() {
        use std::io::BufRead;
        use std::process::{Command, Stdio};
        let f = Fixture::new("offline");
        let launcher = launcher(&f);
        let Some(bwrap) = find_bwrap(std::env::var_os("PATH"), Path::new("/no/project")) else {
            assert!(offline_refusal(Path::new("/no/bwrap"), &launcher).is_some());
            return;
        };
        if let Some(reason) = offline_refusal(&bwrap, &launcher) {
            assert!(reason.contains("--unshare-pid"), "{reason}");
            let ran = offline_command(&bwrap, "echo", &["ran".to_string()]).unwrap().output();
            assert!(ran.is_err() || ran.is_ok_and(|ran| ran.stdout.is_empty()), "refused, and yet it runs: {reason}");
            return;
        }
        let interfaces = "tail -n +3 /proc/net/dev | cut -d: -f1 | tr -d ' '";
        let listed = offline_command(&bwrap, "sh", &["-c".to_string(), interfaces.to_string()]).unwrap().output().unwrap();
        assert_eq!(String::from_utf8_lossy(&listed.stdout).trim(), "lo");
        // This test's own process is one of the system's: its number names nothing in there, nor does
        // its command line.
        let processes = "for each in /proc/[0-9]*; do tr '\\0' ' ' < $each/cmdline; echo; done";
        let seen = offline_command(&bwrap, "sh", &["-c".to_string(), processes.to_string()]).unwrap().output().unwrap();
        let (seen, this) = (String::from_utf8_lossy(&seen.stdout).into_owned(), std::env::current_exe().unwrap());
        assert!(seen.contains("cmdline") && !seen.contains(&*this.to_string_lossy()), "the server sees the system's processes: {seen}");
        // Sleep lengths no other process has: the server's own and that of what it started. Neither
        // reads its input, so its end does not end them.
        let (own, child) = (format!("301.{}", std::process::id()), format!("300.{}", std::process::id()));
        let script = format!("sleep {child} >/dev/null 2>&1 & echo up; exec sleep {own}");
        let server = offline_command(&bwrap, "sh", &["-c".to_string(), script]).unwrap().into_program().unwrap();
        // The session: it starts `bwrap` and is killed with nothing to clean up after itself.
        let mut session = Command::new("sh")
            .args(["-c", "\"$@\" & wait", "session"])
            .arg(server.get_program())
            .args(server.get_args())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(session.stdout.take().unwrap()).read_line(&mut line).unwrap();
        assert_eq!(line, "up\n");
        let left = || [&own, &child].into_iter().filter(|nap| runs(&format!("sleep\0{nap}\0"))).count();
        let wait_for = |count: usize| {
            let started = std::time::Instant::now();
            while left() != count && started.elapsed() < std::time::Duration::from_secs(10) {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            left()
        };
        assert_eq!(wait_for(2), 2, "the server and its child run");
        session.kill().unwrap();
        session.wait().unwrap();
        assert_eq!(wait_for(0), 0, "the session was killed and its server or the server's child still runs");
    }

    /// `bwrap` that is missing, refuses the process space, leaves it or the network out without a word,
    /// never answers or never stops answering.
    #[cfg(unix)]
    #[test]
    fn no_offline_server_starts_where_bwrap_gives_no_process_space() {
        let f = Fixture::new("no-space");
        let launcher = launcher(&f);
        let says = |net: &str, pid: &str| format!("printf '%s\\n' \"{net}\" \"{pid}\"");
        let (own_net, own_pid) = ("$(readlink /proc/self/ns/net)", "$(readlink /proc/self/ns/pid)");
        for (name, body, said) in [
            ("refuses", "case \"$*\" in *--unshare-pid*) echo 'bwrap: no new pid namespace' >&2; exit 1;; esac".into(), "no new pid namespace"),
            ("ignores", "while [ \"$1\" != -- ]; do shift; done; shift; exec \"$@\"".into(), "of the system"),
            ("same-network", says(own_net, "pid:[1]"), "of the system"),
            ("same-processes", says("net:[1]", own_pid), "of the system"),
            ("one-line", "echo 'net:[1]'".into(), "of the system"),
            ("no-names", says("net", "pid"), "of the system"),
            ("silent", "sleep 60 & exec sleep 60".into(), "did not answer"),
            ("endless", "exec yes net:".into(), ""),
        ] {
            let started = std::time::Instant::now();
            let reason = offline_refusal(&program(&f, name, &body), &launcher);
            let reason = reason.unwrap_or_else(|| panic!("{name} was taken for a working bwrap"));
            assert!(reason.contains("--unshare-pid") && reason.contains("/airgapped on"), "{reason}");
            assert!(started.elapsed() < SPACES_ANSWER * 3, "{name} took {:?}", started.elapsed());
            // A system without /proc names no space at all.
            assert!(reason.contains(said) || cfg!(not(target_os = "linux")), "{name}: {reason}");
        }
        let absent = offline_refusal(&f.root.join("absent"), &launcher).expect("there is none");
        assert!(absent.contains("cannot be started"), "{absent}");
        let works = program(&f, "works", &says("net:[1]", "pid:[1]"));
        assert_eq!(offline_refusal(&works, &launcher).is_none(), cfg!(target_os = "linux"));
    }

    #[cfg(unix)]
    #[test]
    fn bwrap_is_taken_by_its_whole_path_and_never_from_the_project() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new("which-bwrap");
        let project = f.root.join("repo");
        for (folder, mode) in [("repo/tools", 0o755), ("text", 0o644), ("tools", 0o755)] {
            std::fs::create_dir_all(f.root.join(folder)).unwrap();
            f.write(&format!("{folder}/bwrap"), "#!/bin/sh\n");
            std::fs::set_permissions(f.root.join(folder).join("bwrap"), std::fs::Permissions::from_mode(mode)).unwrap();
        }
        std::os::unix::fs::symlink(project.join("tools"), f.root.join("link")).unwrap();
        let found = |folders: &[PathBuf]| find_bwrap(Some(std::env::join_paths(folders).unwrap()), &project);
        let (own, link, text, tools) = (project.join("tools"), f.root.join("link"), f.root.join("text"), f.root.join("tools"));
        assert_eq!(found(&[own.clone(), link.clone(), text.clone(), PathBuf::from("tools"), PathBuf::new()]), None);
        assert_eq!(found(&[own, link, text, tools.clone()]), Some(tools.join("bwrap").canonicalize().unwrap()));
        assert_eq!(find_bwrap(None, &project), None);
    }

    #[test]
    fn a_stdio_server_needs_bwrap_at_airgapped_on() {
        let err = setting(&server(json!({"command": "srv"})), Path::new("/bin/ragon"), Path::new("/r"), true, false).unwrap_err();
        assert!(err.contains("bwrap"));
    }

    #[test]
    fn a_header_that_mixes_text_and_a_variable_is_refused() {
        let def = json!({"type": "http", "url": "http://localhost:1/mcp", "headers": {"X-Key": "pre-${SECRET}"}});
        let err = setting(&server(def), Path::new("/bin/ragon"), Path::new("/r"), false, true).unwrap_err();
        assert!(err.contains("X-Key"));
    }

    #[test]
    fn an_http_server_is_not_offered_at_airgapped_on() {
        let def = json!({"type": "http", "url": "http://localhost:1/mcp"});
        assert!(setting(&server(def), Path::new("/bin/ragon"), Path::new("/r"), true, true).is_err());
    }

    #[test]
    fn the_definition_hash_ignores_key_order_but_not_content() {
        let a = server(json!({"command": "srv", "args": ["1"], "env": {"A": "1", "B": "2"}}));
        let b = server(json!({"env": {"B": "2", "A": "1"}, "args": ["1"], "command": "srv"}));
        let c = server(json!({"command": "srv", "args": ["2"], "env": {"A": "1", "B": "2"}}));
        assert_eq!(definition_hash(&a), definition_hash(&b));
        assert_ne!(definition_hash(&a), definition_hash(&c));
        assert!(definition_hash(&a).starts_with("sha256:"));
    }

    #[test]
    fn a_missing_or_garbled_approvals_file_approves_nothing() {
        let f = Fixture::new("garbled");
        let home = f.root.join("codex-home");
        assert!(approved(&home).is_empty());
        std::fs::create_dir_all(approvals_file(&home).parent().unwrap()).unwrap();
        std::fs::write(approvals_file(&home), "{not json").unwrap();
        assert!(approved(&home).is_empty());
        std::fs::write(approvals_file(&home), "{\"approved\": 3}").unwrap();
        assert!(approved(&home).is_empty());
    }
}
