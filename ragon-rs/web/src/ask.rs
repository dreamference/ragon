//! Ask threads' scratch folders (specs/DREAMFERENCE_RAGON_ASK.md §3.1), under
//! `$CODEX_HOME/ask/`.
//!
//! The thread id does not exist yet when `thread/start` is vetted, and a running session's `cwd`
//! cannot be renamed, so each folder is created under a random name and, once the server answers
//! with the new thread's id, `ask/<thread-id>` is made a link to it. The link is also how an Ask
//! thread is recognised later: a thread with one is resumed and forked in its folder, whatever the
//! UI asks for, and uploads for it land there.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::policy::PromptSource;
use ragon_automations_sched::host::known_program_data;

/// Whether a thread id is safe as a file name here.
pub fn valid_thread_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The root of every Ask folder.
pub fn root(codex_home: &Path) -> PathBuf {
    codex_home.join("ask")
}

/// Creates a new, empty folder for one Ask thread.
pub fn new_folder(root: &Path) -> std::io::Result<PathBuf> {
    new_folder_for(root, "ask")
}

/// The prefix of a new folder's name for a prompt: `chat-` for a phone bridge's thread, `q-` for
/// every other. The name is how the model gate's extension tells a phone's thread from a tab's, by
/// its working folder (specs/DREAMFERENCE_RAGON_CHAT.md §16.3): nothing extra reaches the model.
pub fn folder_prefix(prompt: &str) -> &'static str {
    match prompt {
        "chat" => "chat-",
        "answers" => "answers-",
        _ => "q-",
    }
}

/// Creates a new, empty folder for one Ask thread started with the prompt `prompt`.
pub fn new_folder_for(root: &Path, prompt: &str) -> std::io::Result<PathBuf> {
    crate::auth::private_dir(root)?;
    let folder = root.join(format!("{}{}", folder_prefix(prompt), crate::auth::random_hex(8)));
    std::fs::create_dir(&folder)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700))?;
    }
    folder.canonicalize()
}

/// The folder of an Ask thread, or None for any other thread.
pub fn folder_of(root: &Path, thread_id: &str) -> Option<PathBuf> {
    if !valid_thread_id(thread_id) {
        return None;
    }
    let link = root.join(thread_id);
    // Off Unix `link_thread` writes a short folder name instead of a symlink.
    let marker = link.symlink_metadata().ok()?;
    let link = if marker.is_file() {
        use std::io::Read;
        let mut name = String::new();
        std::fs::File::open(&link).ok()?.take(256).read_to_string(&mut name).ok()?;
        let mut components = Path::new(name.trim()).components();
        let std::path::Component::Normal(name) = components.next()? else { return None };
        if marker.len() >= 256 || components.next().is_some() {
            return None;
        }
        root.join(name)
    } else {
        link
    };
    let folder = link.canonicalize().ok()?;
    let root = root.canonicalize().ok()?;
    (folder.is_dir() && folder.parent() == Some(root.as_path())).then_some(folder)
}

/// Whether a path is one of the Ask folders.
pub fn is_folder(root: &Path, path: &Path) -> bool {
    let (Ok(path), Ok(root)) = (path.canonicalize(), root.canonicalize()) else { return false };
    path.is_dir() && path.parent() == Some(root.as_path())
}

/// Whether a path is a folder a Work thread may work in: an existing directory named by an absolute
/// path, neither the Ask root nor inside it, links resolved. An Ask thread's fork may move there (a
/// project's primary folder, DESKTOP §16 B33).
pub fn is_work_folder(root: &Path, path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let Ok(path) = path.canonicalize() else { return false };
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    path.is_dir() && !path.starts_with(&root)
}

/// Names a folder after the thread that works in it: `ask/<thread-id>` → the folder.
pub fn link_thread(root: &Path, thread_id: &str, folder: &Path) -> std::io::Result<()> {
    if !valid_thread_id(thread_id) {
        return Err(std::io::Error::other(format!("not a thread id: {thread_id}")));
    }
    let link = root.join(thread_id);
    if link.symlink_metadata().is_ok() {
        return Ok(());
    }
    let target = folder.file_name().map(PathBuf::from).unwrap_or_else(|| folder.to_path_buf());
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, link);
    #[cfg(not(unix))]
    return std::fs::write(link, target.to_string_lossy().as_bytes());
}

/// Whether a paired device's name is a phone bridge's device name (`signal-bridge`, or a named
/// Signal bridge instance `signal-<instance>`).
pub fn is_bridge_device(name: &str) -> bool {
    if name == "signal-bridge" {
        return true;
    }
    let Some(instance) = name.strip_prefix("signal-") else {
        return false;
    };
    !instance.is_empty()
        && instance.len() <= 12
        && instance != "default"
        && instance.as_bytes()[0].is_ascii_lowercase()
        && instance.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The user's `[sandbox_workspace_write]` in `$CODEX_HOME/config.toml`, as the app-server reads it
/// for `sandbox: "workspace-write"`. The launcher writes `network_access = true` when it is absent
/// (the owner's decision), so absent counts as true; a writable root that is not an
/// absolute path is left out, since the app-server refuses a turn naming one. The air gap is not
/// read here: the caller turns the network off for a thread at `on`.
pub fn configured_workspace_sandbox(codex_home: &Path) -> crate::policy::WorkspaceSandbox {
    let text = std::fs::read_to_string(codex_home.join("config.toml")).unwrap_or_default();
    let table = text
        .parse::<toml::Table>()
        .ok()
        .and_then(|root| root.get("sandbox_workspace_write").and_then(toml::Value::as_table).cloned())
        .unwrap_or_default();
    let flag = |key: &str, absent: bool| table.get(key).and_then(toml::Value::as_bool).unwrap_or(absent);
    crate::policy::WorkspaceSandbox {
        network_access: flag("network_access", true),
        writable_roots: table
            .get("writable_roots")
            .and_then(toml::Value::as_array)
            .map(|roots| {
                roots
                    .iter()
                    .filter_map(toml::Value::as_str)
                    .filter(|root| Path::new(root).is_absolute())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        exclude_tmpdir_env_var: flag("exclude_tmpdir_env_var", false),
        exclude_slash_tmp: flag("exclude_slash_tmp", false),
    }
}

/// The requirements files that can turn `in_app_local_automation` off: `requirements.toml` in
/// `codex_home`, then the machine's (`/etc/codex/requirements.toml` off Windows; on Windows the
/// administrator's file under `program_data`, `<ProgramData>\<vendor>\Codex\requirements.toml`).
fn requirements_files(codex_home: &Path, windows: bool, program_data: Option<PathBuf>) -> Vec<PathBuf> {
    let mut paths = vec![codex_home.join("requirements.toml")];
    if windows {
        let base = program_data.filter(|dir| dir.is_absolute()).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        paths.push(base.join("OpenAI").join("Codex").join("requirements.toml"));
    } else {
        paths.push(PathBuf::from("/etc/codex/requirements.toml"));
    }
    paths
}

fn automations_enabled_in(paths: &[PathBuf]) -> bool {
    !paths.iter().any(|path| ragon_automations_sched::host::requirements_disable_automations(path))
}

/// Whether `in_app_local_automation` is enabled by requirements (AUTOMATIONS §1.1 row 2).
pub fn configured_automations_enabled(codex_home: &Path) -> bool {
    automations_enabled_in(&requirements_files(codex_home, cfg!(windows), known_program_data()))
}

/// What the policy layer asks while vetting one message: the named prompt's text, fetched before
/// the message is vetted, and the Ask folders.
pub struct MessagePrompts<'a> {
    pub root: &'a Path,
    /// The prompt the message names, and its composed text.
    pub composed: Option<(String, String)>,
    /// The folder a vetted `thread/start` created, if it created one.
    pub created: Mutex<Option<PathBuf>>,
    /// Whether the configured air-gap level is `on`, read when the message arrived.
    pub airgapped_on: bool,
    /// The folder the thread the message names works in, when the server has said: a thread's
    /// air-gap level is read with that repository's configuration file too.
    pub thread_folder: Option<PathBuf>,
}

impl<'a> MessagePrompts<'a> {
    fn codex_home(&self) -> &Path {
        self.root.parent().unwrap_or(self.root)
    }

    /// Whether the repository thread `thread_id` runs with Full Access now: its checkout holds a
    /// grant that still stands (`ChatRepos::effective_full_access`: the node's setting on, the
    /// checkout writable, its air gap off) and the thread's own air gap is off. A grant that no
    /// longer stands is dropped, so it never comes back without the phrase typed again.
    fn repo_thread_full_access_with(&self, server: &crate::server::Server, thread_id: &str) -> bool {
        let Some(record) = server.chat_repos.find_by_app_thread(self.codex_home(), thread_id) else {
            return false;
        };
        let settings = crate::chat_repos::ChatReposSettings::load_from(server.config.user_config.as_deref());
        if !server.chat_repos.effective_full_access(&settings, &record) {
            return false;
        }
        if self.airgapped_on(Some(thread_id))
            || crate::server::thread_airgapped_on(Some(thread_id), Some(Path::new(&record.dir)))
        {
            server.chat_repos.revoke_full_access(&record.thread);
            return false;
        }
        true
    }

    /// Marks whether this message came from a paired phone bridge tab.
    pub fn with_bridge(self, bridge: bool) -> TabPrompts<'a> {
        TabPrompts {
            inner: self,
            bridge,
            answers_only: false,
            owned_thread: None,
            server: None,
        }
    }
}

/// [`MessagePrompts`] with the tab's phone-bridge flag attached.
pub struct TabPrompts<'a> {
    pub inner: MessagePrompts<'a>,
    pub bridge: bool,
    /// A messenger group's answers-only link (`policy.json` `answersOnly`).
    pub answers_only: bool,
    pub owned_thread: Option<String>,
    pub server: Option<&'a crate::server::Server>,
}

impl<'a> TabPrompts<'a> {
    /// The user's chosen desk folder, checked now (desk_phone.rs), or why there is none.
    fn chosen_desk_folder(&self) -> Result<PathBuf, String> {
        let server = self.server.ok_or_else(|| crate::desk_phone::NO_FOLDER.to_string())?;
        let settings = crate::chat_settings::ChatSettings::load_for(Some(&server.config.codex_home), server.config.user_config.as_deref());
        if !settings.desk_work {
            return Err(crate::desk_phone::DISABLED.into());
        }
        crate::desk_phone::chosen_folder(settings.desk_folder.as_deref().filter(|_| settings.desk_work), &server.config.codex_home, server.config.user_config.as_deref())
    }

    /// The folder of a desk thread from a phone, while it is still the chosen one.
    fn desk_thread_folder(&self, thread_id: &str) -> Option<String> {
        let server = self.server?;
        let settings = crate::chat_settings::ChatSettings::load_for(Some(&server.config.codex_home), server.config.user_config.as_deref());
        crate::desk_phone::folder_of(&server.config.codex_home, thread_id, settings.desk_folder.as_deref().filter(|_| settings.desk_work), server.config.user_config.as_deref())
            .map(|folder| folder.to_string_lossy().into_owned())
    }

    /// Attaches the running [`crate::server::Server`] so repository Full Access grants are checked
    /// directly against its [`crate::chat_repos::ChatRepos`] and configuration.
    pub fn with_server(mut self, server: &'a crate::server::Server) -> Self {
        self.server = Some(server);
        self
    }

    /// Marks the message as coming over the answers-only link, which is also a bridge.
    pub fn with_answers_only(mut self, answers_only: bool) -> Self {
        self.answers_only = answers_only;
        self.bridge = self.bridge || answers_only;
        self
    }
}

impl PromptSource for MessagePrompts<'_> {
    fn composed(&self, name: &str) -> Result<String, String> {
        match &self.composed {
            Some((composed_name, text)) if composed_name == name => Ok(text.clone()),
            _ => Err(format!("the prompt {name} could not be composed")),
        }
    }

    fn new_scratch_folder(&self, prompt: &str) -> Result<String, String> {
        let folder = new_folder_for(self.root, prompt).map_err(|err| format!("could not create an Ask folder: {err}"))?;
        *self.created.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(folder.clone());
        Ok(folder.to_string_lossy().into_owned())
    }

    fn scratch_folder_of(&self, thread_id: &str) -> Option<String> {
        folder_of(self.root, thread_id).map(|folder| folder.to_string_lossy().into_owned())
    }

    fn desk_shell_path(&self, cwd: &str, view: Option<&str>) -> Option<String> {
        crate::desk_path::path_for(self.codex_home(), cwd, view)
    }

    fn airgapped_on(&self, thread_id: Option<&str>) -> bool {
        match thread_id {
            None => self.airgapped_on,
            Some(thread) => crate::server::thread_airgapped_on(Some(thread), self.thread_folder.as_deref()),
        }
    }

    fn work_folder(&self, cwd: &str) -> bool {
        is_work_folder(self.root, Path::new(cwd))
    }

    fn project_root(&self, path: &str) -> Option<bool> {
        let codex_home = self.codex_home();
        let account = crate::project_folders::account_segment(&crate::auth::state_dir(codex_home), codex_home);
        Some(crate::project_folders::own_folder(codex_home, &account, path).is_some())
    }

    fn repo_checkout(&self, cwd: &str) -> Option<bool> {
        crate::chat_repos::repo_checkout(self.codex_home(), Path::new(cwd))
    }

    fn repo_thread_cwd(&self, thread_id: &str) -> Option<String> {
        crate::chat_repos::repo_thread_cwd(self.codex_home(), thread_id)
    }

    fn is_bridge(&self) -> bool {
        false
    }

    fn workspace_sandbox(&self, thread_id: &str) -> crate::policy::WorkspaceSandbox {
        let mut sandbox = configured_workspace_sandbox(self.codex_home());
        let checkout = self.repo_thread_cwd(thread_id).map(PathBuf::from);
        if self.airgapped_on(Some(thread_id))
            || checkout.is_some_and(|cwd| crate::server::thread_airgapped_on(Some(thread_id), Some(&cwd)))
        {
            sandbox.network_access = false;
        }
        sandbox
    }

    fn automations_enabled(&self) -> bool {
        configured_automations_enabled(self.codex_home())
    }
}

impl PromptSource for TabPrompts<'_> {
    fn composed(&self, name: &str) -> Result<String, String> {
        self.inner.composed(name)
    }

    fn new_scratch_folder(&self, prompt: &str) -> Result<String, String> {
        self.inner.new_scratch_folder(prompt)
    }

    fn scratch_folder_of(&self, thread_id: &str) -> Option<String> {
        self.inner.scratch_folder_of(thread_id)
    }

    fn desk_shell_path(&self, cwd: &str, view: Option<&str>) -> Option<String> {
        self.inner.desk_shell_path(cwd, view)
    }

    fn airgapped_on(&self, thread_id: Option<&str>) -> bool {
        self.inner.airgapped_on(thread_id)
    }

    fn repo_checkout(&self, cwd: &str) -> Option<bool> {
        self.inner.repo_checkout(cwd)
    }

    /// A desk thread is pinned like a repository thread: its chosen folder, the pinned sandbox and
    /// approvals on every resume, fork and turn.
    fn repo_thread_cwd(&self, thread: &str) -> Option<String> {
        self.checked_thread_cwd(thread).ok().flatten()
    }

    fn checked_thread_cwd(&self, thread: &str) -> Result<Option<String>, String> {
        if let Some(server) = self.server {
            let settings = crate::chat_settings::ChatSettings::load_for(Some(&server.config.codex_home), server.config.user_config.as_deref());
            if let Some(folder) = crate::desk_phone::checked_thread(&server.config.codex_home, thread, settings.desk_folder.as_deref().filter(|_| settings.desk_work), server.config.user_config.as_deref())? {
                return Ok(Some(folder.to_string_lossy().into_owned()));
            }
        }
        let cwd = self.inner.repo_thread_cwd(thread);
        // Without its checkout a repository thread would run in no folder and with no pinned sandbox.
        if cwd.is_none() && let Some(repo) = crate::chat_repos::released_repo_of(self.inner.codex_home(), thread) {
            return Err(format!("This chat's checkout of {repo} was idle and has been removed. Open {repo} again to go on: its branch is kept."));
        }
        Ok(cwd)
    }

    fn desk_folder(&self) -> Result<String, String> {
        let folder = self.chosen_desk_folder()?;
        if crate::desk_phone::sealed(None, &folder) { return Err("The desk folder is airgapped.".into()); }
        Ok(folder.to_string_lossy().into_owned())
    }

    /// Only a tab that carries the running server can say a thread has Full Access; without one
    /// the answer is no.
    fn repo_thread_full_access(&self, thread_id: &str) -> bool {
        self.server
            .is_some_and(|server| self.inner.repo_thread_full_access_with(server, thread_id))
    }

    fn is_bridge(&self) -> bool {
        self.bridge
    }

    fn owns_answers_thread(&self, thread_id: &str) -> bool {
        self.owned_thread.as_deref() == Some(thread_id)
    }

    fn is_answers_only(&self) -> bool {
        self.answers_only
    }

    fn work_folder(&self, cwd: &str) -> bool {
        self.inner.work_folder(cwd)
    }

    fn project_root(&self, path: &str) -> Option<bool> {
        let Some(server) = self.server else { return self.inner.project_root(path) };
        let account = crate::project_folders::account_segment(&server.config.state_dir, &server.config.codex_home);
        Some(crate::project_folders::own_folder(&server.config.codex_home, &account, path).is_some())
    }

    fn workspace_sandbox(&self, thread_id: &str) -> crate::policy::WorkspaceSandbox {
        let mut sandbox = self.inner.workspace_sandbox(thread_id);
        // A desk thread's folder has its own air-gap level: the strictest of the two holds.
        if let Some(folder) = self.desk_thread_folder(thread_id)
            && crate::server::thread_airgapped_on(Some(thread_id), Some(Path::new(&folder)))
        {
            sandbox.network_access = false;
        }
        sandbox
    }

    fn automations_enabled(&self) -> bool {
        self.inner.automations_enabled()
    }
}

/// Runs the sole external capability of an answers turn. The tool receives one query argument
/// after the option terminator. It cannot select a command, a URL to fetch, or a result count.
pub(crate) async fn answer_search(ragon: &Path, params: &serde_json::Value, active: Option<&str>, sealed: bool) -> serde_json::Value {
    use serde_json::json;

    let refused = || json!({"success": false, "contentItems": []});
    let args = &params["arguments"];
    let Some(query) = args.get("query").and_then(serde_json::Value::as_str) else { return refused() };
    if sealed || active.is_none() || active != params["turnId"].as_str() || params["tool"] != "ragon_search"
        || !params["namespace"].is_null() || !args.as_object().is_some_and(|fields| fields.len() == 1)
        || query.trim().is_empty() || query.len() > 512 || query.chars().any(char::is_control)
    {
        return refused();
    }
    let program = ragon.with_file_name(format!("ragon-search{}", std::env::consts::EXE_SUFFIX));
    search_rows(program, query, std::time::Duration::from_secs(12)).await.unwrap_or_else(|why| {
        eprintln!("The search of an answers turn gave nothing: {why}");
        refused()
    })
}

/// Runs the search program once and returns its rows as the tool's answer, or why there is none.
async fn search_rows(program: PathBuf, query: &str, limit: std::time::Duration) -> Result<serde_json::Value, String> {
    use serde_json::json;
    use std::process::Stdio;
    use tokio::io::AsyncReadExt;

    let unstarted = |why: String| format!("the search program could not be started: {why}");
    let search = async {
        let program = ragon_safegit::programs::given(program).and_then(|found| found.into_program()).map_err(|err| unstarted(err.to_string()))?;
        let mut child = tokio::process::Command::from(program)
            .args(["--json", "-n", "3", "--", query]).stdin(Stdio::null())
            .stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true).spawn().map_err(|err| unstarted(err.to_string()))?;
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        // Each pipe is closed when its reader is done, so that a program that writes more ends.
        let answer = async {
            let mut bytes = Vec::new();
            if let Some(stdout) = stdout {
                stdout.take(16385).read_to_end(&mut bytes).await?;
            }
            Ok::<_, std::io::Error>(bytes)
        };
        let said = async {
            let mut bytes = Vec::new();
            if let Some(mut stderr) = stderr {
                let _ = (&mut stderr).take(1024).read_to_end(&mut bytes).await;
                let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            }
            bytes
        };
        let (answer, said) = tokio::join!(answer, said);
        let answer = answer.map_err(|err| format!("the search program's answer could not be read: {err}"))?;
        if answer.len() > 16384 {
            return Err("the search program's answer is too long".to_string());
        }
        let status = child.wait().await.map_err(|err| format!("the search program's end could not be read: {err}"))?;
        if !status.success() {
            let said = ragon_log::shown::field(String::from_utf8_lossy(&said).trim());
            return Err(format!("the search program ended with {status}: {said}"));
        }
        let result: serde_json::Value = serde_json::from_slice(&answer).unwrap_or_default();
        match result.get("results").and_then(serde_json::Value::as_array) {
            Some(rows) if rows.len() <= 3 => Ok(json!({"success":true, "contentItems":[{"type":"inputText","text":json!(rows).to_string()}]})),
            _ => Err("the search program's answer is no search result".to_string()),
        }
    };
    tokio::time::timeout(limit, search).await.unwrap_or_else(|_| Err("the search program gave no answer in time".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn scoped_search_requires_a_live_turn_and_open_air_gap() {
        use serde_json::json;
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("answer-search");
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("called");
        let binary = dir.join("ragon-search");
        std::fs::write(&binary, r#"#!/bin/sh
[ "$#" = 5 ] && [ "$1" = --json ] && [ "$2" = -n ] && [ "$3" = 3 ] && [ "$4" = -- ] || exit 1
touch "${0%/*}/called"
if [ "$5" = large ]; then head -c 17000 /dev/zero; else echo '{"results":[]}'; fi
"#).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let program = dir.join("ragon");
        let mut params = json!({"tool":"ragon_search","turnId":"turn","arguments":{"query":"example"}});
        for (active, sealed) in [(None,false), (Some("other"),false), (Some("turn"),true)] {
            assert_eq!(answer_search(&program, &params, active, sealed).await["success"], false);
            assert!(!marker.exists());
        }
        params["arguments"]["query"] = json!("x".repeat(513));
        assert_eq!(answer_search(&program, &params, Some("turn"), false).await["success"], false);
        assert!(!marker.exists());
        params["arguments"]["query"] = json!("example");
        assert_eq!(answer_search(&program, &params, Some("turn"), false).await["success"], true);
        assert!(marker.is_file());
        params["arguments"]["query"] = json!("large");
        assert_eq!(answer_search(&program, &params, Some("turn"), false).await["success"], false);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_search_without_an_answer_says_why() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("search-reason");
        let program = dir.join("ragon-search");
        std::fs::write(&program, r#"#!/bin/sh
case "$5" in
slow) exec sleep 30 ;;
refused) echo "the search index is not set up" >&2; exit 3 ;;
noisy) head -c 200000 /dev/zero >&2; exit 4 ;;
large) head -c 17000 /dev/zero ;;
words) echo "not JSON" ;;
*) echo '{"results":[]}' ;;
esac
"#).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let limit = std::time::Duration::from_secs(5);
        assert!(search_rows(program.clone(), "example", limit).await.is_ok());
        let refused = search_rows(program.clone(), "refused", limit).await.unwrap_err();
        assert!(refused.contains("exit status: 3") && refused.contains("the search index is not set up"), "{refused:?}");
        let noisy = search_rows(program.clone(), "noisy", limit).await.unwrap_err();
        assert!(noisy.contains("exit status: 4") && noisy.len() < 8192, "{}", noisy.len());
        let slow = search_rows(program.clone(), "slow", std::time::Duration::from_millis(300)).await.unwrap_err();
        assert!(slow.contains("no answer in time"), "{slow:?}");
        let large = search_rows(program.clone(), "large", limit).await.unwrap_err();
        assert!(large.contains("too long"), "{large:?}");
        let words = search_rows(program.clone(), "words", limit).await.unwrap_err();
        assert!(words.contains("no search result"), "{words:?}");
        let missing = search_rows(dir.join("absent"), "example", limit).await.unwrap_err();
        assert!(missing.contains("could not be started"), "{missing:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-web-ask-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_folder_is_named_after_its_thread_once_the_thread_exists() {
        let home = scratch("link");
        let root = root(&home);
        let folder = new_folder(&root).unwrap();
        assert!(is_folder(&root, &folder));
        assert_eq!(folder_of(&root, "0199-thread"), None);
        link_thread(&root, "0199-thread", &folder).unwrap();
        assert_eq!(folder_of(&root, "0199-thread"), Some(folder.clone()));
        // A second link for the same thread changes nothing.
        link_thread(&root, "0199-thread", &folder).unwrap();
        assert!(link_thread(&root, "../escape", &folder).is_err());
        assert_eq!(folder_of(&root, "../escape"), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_windows_machine_requirements_file_turns_the_gate_off() {
        let home = tempfile::tempdir().unwrap();
        let program_data = tempfile::tempdir().unwrap();
        let files = requirements_files(home.path(), true, Some(program_data.path().to_path_buf()));
        assert_eq!(files.len(), 2);
        assert!(files[1].starts_with(program_data.path()) && files[1].ends_with("requirements.toml"));
        assert!(automations_enabled_in(&files));
        std::fs::create_dir_all(files[1].parent().unwrap()).unwrap();
        std::fs::write(&files[1], "[features]\nin_app_local_automation = false\n").unwrap();
        assert!(!automations_enabled_in(&files));
        // Off Windows the machine file is /etc/codex's, not ProgramData's.
        assert_eq!(requirements_files(home.path(), false, Some(program_data.path().to_path_buf()))[1], PathBuf::from("/etc/codex/requirements.toml"));
    }

    #[test]
    fn the_windows_machine_folder_never_comes_from_the_environment() {
        // No folder from the system, or a relative one: the default, never a caller's value.
        for given in [None, Some(PathBuf::from("relative/dir"))] {
            let files = requirements_files(Path::new("h"), true, given);
            assert!(files[1].starts_with(r"C:\ProgramData"), "{:?}", files[1]);
        }
        #[cfg(not(windows))]
        assert_eq!(known_program_data(), None);
        #[cfg(windows)]
        {
            // SAFETY: a test-only change of the process environment on one thread of this test.
            unsafe { std::env::set_var("ProgramData", r"C:\attacker") };
            assert_ne!(known_program_data().unwrap(), PathBuf::from(r"C:\attacker"));
        }
    }

    #[test]
    fn requirements_toml_can_disable_in_app_local_automation() {
        let home = scratch("requirements");
        assert!(configured_automations_enabled(&home));
        std::fs::write(home.join("requirements.toml"), "[features]\nin_app_local_automation = false\n").unwrap();
        assert!(!configured_automations_enabled(&home));
        std::fs::write(home.join("requirements.toml"), "[features]\nin_app_local_automation = true\n").unwrap();
        assert!(configured_automations_enabled(&home));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_requirements_file_that_cannot_be_read_turns_the_gate_off() {
        let home = scratch("requirements-broken");
        for text in [&b"[features\n"[..], b"features = 1\n", b"\xff\n"] {
            std::fs::write(home.join("requirements.toml"), text).unwrap();
            assert!(!configured_automations_enabled(&home), "{text:?}");
        }
        std::fs::remove_file(home.join("requirements.toml")).unwrap();
        std::fs::create_dir(home.join("requirements.toml")).unwrap();
        assert!(!configured_automations_enabled(&home));
        let _ = std::fs::remove_dir_all(&home);
    }

    // Bug #2462.
    #[test]
    fn a_requirements_switch_that_is_not_plain_true_turns_the_gate_off() {
        let home = scratch("requirements-values");
        for (value, enabled) in [("true", true), ("false", false), ("\"true\"", false), ("1", false), ("[true]", false)] {
            std::fs::write(home.join("requirements.toml"), format!("[features]\nin_app_local_automation = {value}\n")).unwrap();
            assert_eq!(configured_automations_enabled(&home), enabled, "value {value}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_phone_threads_folder_says_so_in_its_name() {
        let home = scratch("prefix");
        let root = root(&home);
        let chat = new_folder_for(&root, "chat").unwrap();
        let ask = new_folder_for(&root, "ask").unwrap();
        let name = |p: &Path| p.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name(&chat).starts_with("chat-") && name(&chat).len() == 5 + 16, "{chat:?}");
        assert!(name(&ask).starts_with("q-") && is_folder(&root, &chat) && is_folder(&root, &ask));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_work_folder_is_an_existing_folder_outside_the_ask_root() {
        let home = scratch("work");
        let root = root(&home);
        let question = new_folder(&root).unwrap();
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        assert!(is_work_folder(&root, &repo));
        assert!(!is_work_folder(&root, &question), "another question's folder");
        assert!(!is_work_folder(&root, &root), "the Ask root itself");
        assert!(!is_work_folder(&root, &home.join("missing")), "a folder that does not exist");
        assert!(!is_work_folder(&root, Path::new("repo")), "a relative path");
        std::fs::write(home.join("file"), "x").unwrap();
        assert!(!is_work_folder(&root, &home.join("file")), "a file");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&question, home.join("into-ask")).unwrap();
            assert!(!is_work_folder(&root, &home.join("into-ask")), "a link into the Ask root");
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_link_out_of_the_ask_root_is_not_an_ask_folder() {
        let home = scratch("outside");
        let root = root(&home);
        std::fs::create_dir_all(&root).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&home, root.join("planted")).unwrap();
            assert_eq!(folder_of(&root, "planted"), None);
            assert!(!is_folder(&root, &home));
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_repository_turns_workspace_sandbox_is_the_users_with_no_network_at_on() {
        let home = scratch("workspace-sandbox");
        // An absolute path on this platform: a relative root is dropped.
        let skills = if cfg!(windows) { "C:/codex/skills" } else { "/codex/skills" };
        // The launcher writes `network_access = true` when absent: absent is true.
        assert_eq!(
            configured_workspace_sandbox(&home),
            crate::policy::WorkspaceSandbox { network_access: true, ..Default::default() }
        );
        std::fs::write(
            home.join("config.toml"),
            format!("[sandbox_workspace_write]\nnetwork_access = false\nwritable_roots = [\"{skills}\", \"relative\", 3]\nexclude_slash_tmp = true\n"),
        )
        .unwrap();
        assert_eq!(
            configured_workspace_sandbox(&home),
            crate::policy::WorkspaceSandbox {
                network_access: false,
                writable_roots: vec![skills.to_string()],
                exclude_tmpdir_env_var: false,
                exclude_slash_tmp: true,
            }
        );

        // The file says network on, the checkout's air gap says on: the turn gets no network.
        std::fs::write(
            home.join("config.toml"),
            format!("[sandbox_workspace_write]\nnetwork_access = true\nwritable_roots = [\"{skills}\"]\n"),
        )
        .unwrap();
        let root = root(&home);
        std::fs::create_dir_all(&root).unwrap();
        let checkout = crate::chat_repos::root_dir(&home).join("org_widget").join("cafef00d");
        std::fs::create_dir_all(&checkout).unwrap();
        let record = crate::chat_repos::CheckoutRecord {
            thread: "cafef00d".to_string(),
            repo: "org/widget".to_string(),
            bridge: "telegram".to_string(),
            chat: "c".to_string(),
            device: "telegram-app".to_string(),
            dir: checkout.to_string_lossy().into_owned(),
            branch: Some("phone/cafef00d".to_string()),
            base: "main".to_string(),
            app_threads: vec!["app-net".to_string()],
            read_only: false,
            created: 1,
            last_used: 1,
        };
        crate::chat_repos::save_index(&home, &[record]).unwrap();
        let prompts = MessagePrompts {
            root: &root,
            composed: None,
            created: Mutex::new(None),
            airgapped_on: false,
            thread_folder: None,
        }
        .with_bridge(false);
        let open = prompts.workspace_sandbox("app-net");
        assert!(open.network_access && open.writable_roots == vec![skills.to_string()]);
        std::fs::write(checkout.join("dreamference.toml"), "ragon_airgapped = \"on\"\n").unwrap();
        let closed = prompts.workspace_sandbox("app-net");
        assert!(!closed.network_access, "the air gap at on takes the network away");
        assert_eq!(closed.writable_roots, vec![skills.to_string()]);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn bridge_device_names_and_message_prompts_repo_checks() {
        assert!(is_bridge_device("signal-bridge"));
        assert!(is_bridge_device("signal-work"));
        assert!(!is_bridge_device("signal-default"));
        assert!(!is_bridge_device("signal-"));
        assert!(!is_bridge_device("owner"));
        assert!(!is_bridge_device("My iPhone"));

        let home = scratch("repo-prompts");
        let root = root(&home);
        std::fs::create_dir_all(&root).unwrap();
        let checkout = crate::chat_repos::root_dir(&home).join("org_widget").join("deadbeef");
        let outside = home.join("outside");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let record = crate::chat_repos::CheckoutRecord {
            thread: "deadbeef".to_string(),
            repo: "org/widget".to_string(),
            bridge: "signal".to_string(),
            chat: "note-to-self".to_string(),
            device: "signal-bridge".to_string(),
            dir: checkout.to_string_lossy().into_owned(),
            branch: Some("phone/deadbeef".to_string()),
            base: "main".to_string(),
            app_threads: Vec::new(),
            read_only: false,
            created: 1,
            last_used: 1,
        };
        crate::chat_repos::save_index(&home, &[record]).unwrap();

        let prompts = MessagePrompts {
            root: &root,
            composed: None,
            created: Mutex::new(None),
            airgapped_on: false,
            thread_folder: None,
        }
        .with_bridge(true);

        // As recorded: the scratch path is canonical on Unix; on Windows a canonical path is verbatim
        // (`\\?\`) and the record keeps the path as given.
        let canonical_checkout = if cfg!(windows) {
            checkout.to_string_lossy().into_owned()
        } else {
            checkout.canonicalize().unwrap().to_string_lossy().into_owned()
        };
        assert!(prompts.is_bridge());
        assert_eq!(prompts.repo_checkout(&checkout.to_string_lossy()), Some(false));
        assert_eq!(prompts.repo_checkout(&outside.to_string_lossy()), None);
        assert_eq!(prompts.repo_thread_cwd("app-t1"), None);
        assert!(crate::chat_repos::record_app_thread(&home, &checkout, "app-t1").unwrap());
        assert_eq!(prompts.repo_thread_cwd("app-t1").map(|dir| if cfg!(windows) { dir } else { std::fs::canonicalize(dir).unwrap().to_string_lossy().into_owned() }), Some(canonical_checkout.clone()));
        assert!(crate::chat_repos::record_app_thread(&home, &checkout, "app-t2").unwrap());
        assert_eq!(prompts.repo_thread_cwd("app-t1").map(|dir| if cfg!(windows) { dir } else { std::fs::canonicalize(dir).unwrap().to_string_lossy().into_owned() }), Some(canonical_checkout.clone()));
        assert_eq!(prompts.repo_thread_cwd("app-t2").map(|dir| if cfg!(windows) { dir } else { std::fs::canonicalize(dir).unwrap().to_string_lossy().into_owned() }), Some(canonical_checkout));
        assert!(!prompts.repo_thread_full_access("app-t1"));

        let state_dir = crate::auth::state_dir(&home);
        let user_config = home.join("config.toml");
        std::fs::write(&user_config, "[chat_repos]\nfull_access = true\n").unwrap();
        let server = crate::server::Server::new(crate::server::Config {
            codex_home: home.clone(),
            state_dir: state_dir.clone(),
            port: 3100,
            lan_names: Vec::new(),
            public_names: Vec::new(),
            socket: home.join("s.sock"),
            launch: crate::app_server::Launch {
                ragon: home.join("ragon"),
                env: Vec::new(),
                log: state_dir.join("app-server.log"),
            },
            images_dir: home.join("images"),
            speech_addr: "127.0.0.1:9".to_string(),
            accounts_addr: "127.0.0.1:9".to_string(),
            user_config: Some(user_config.clone()),
            forge_url: None,
            phone_admin: None,
            monitor: None,
            monitor_store: None,
            accounts_url: None,
        })
        .unwrap();

        // A tab without the running server never says Full Access.
        server.chat_repos.grant_full_access("deadbeef");
        assert!(!prompts.repo_thread_full_access("app-t1"));
        let tab = MessagePrompts {
            root: &root,
            composed: None,
            created: Mutex::new(None),
            airgapped_on: false,
            thread_folder: None,
        }
        .with_bridge(false)
        .with_server(&server);
        assert!(tab.repo_thread_full_access("app-t1") && tab.repo_thread_full_access("app-t2"));
        assert!(!tab.repo_thread_full_access("app-t3"), "a thread of no checkout");

        // The node's setting turned off drops the grant: turned on again, it does not come back.
        std::fs::write(&user_config, "[chat_repos]\nfull_access = false\n").unwrap();
        assert!(!tab.repo_thread_full_access("app-t1"));
        std::fs::write(&user_config, "[chat_repos]\nfull_access = true\n").unwrap();
        assert!(!tab.repo_thread_full_access("app-t1"));
        assert!(!server.chat_repos.is_full_access_granted("deadbeef"));

        // The air gap turned on in the checkout drops it too.
        server.chat_repos.grant_full_access("deadbeef");
        assert!(tab.repo_thread_full_access("app-t1"));
        let wt_cfg = checkout.join("dreamference.toml");
        std::fs::write(&wt_cfg, "ragon_airgapped = \"on\"\n").unwrap();
        assert!(!tab.repo_thread_full_access("app-t1"));
        std::fs::remove_file(&wt_cfg).unwrap();
        assert!(!tab.repo_thread_full_access("app-t1"));

        server.chat_repos.grant_full_access("deadbeef");
        assert!(tab.repo_thread_full_access("app-t1"));
        server.chat_repos.revoke_full_access("deadbeef");
        assert!(!tab.repo_thread_full_access("app-t1"));

        let _ = std::fs::remove_dir_all(&home);
    }
}
