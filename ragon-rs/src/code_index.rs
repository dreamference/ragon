//! The launcher's two calls to `ragon-code`, the code index router
//! (specs/DREAMFERENCE_RAGON_CODE_INDEX.md §4.2). The router is a program of its own, so this is
//! all the launcher knows about it:
//!
//! 1. it starts `ragon-code session --parent-pid <this process>` detached, outside Codex's
//!    sandbox (the launcher runs before Codex sandboxes anything), and continues;
//! 2. it appends what `ragon-code prompt-block` prints to the model's prompt, so the commands and
//!    the prompt that describes them live in one place.
//!
//! 3. it offers the index to the model as tools: the `-c mcp_servers.…` arguments that make Codex
//!    start `ragon-code mcp` for the session ([`with_tools`]), and one sentence of Codex's own
//!    prompt rewritten to name the index before `rg` ([`search_habit`]).
//!
//! With `ragon-code` not installed, all of it is skipped and nothing changes.
//!
//! **Why tools, and why the sentence** (measured, specs/DREAMFERENCE_RAGON_CODE_INDEX.md
//! §15). With the commands only described at the end of the prompt, the model queried the index
//! almost never, in recorded sessions and on SWE-bench: its habit for "find the
//! code" is `grep`, which Codex's prompt itself teaches ("you reach first for `rg`"), and a
//! program named in prose does not compete with that. Declared as function tools, the same
//! operations were the first thing it called.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;

/// Where `ragon-admin codex build` installs `ragon-code`: beside `ragon`, never looked up on
/// PATH, for the same reason `ragon` itself is not.
pub fn binary() -> Option<PathBuf> {
    let path = match std::env::var_os("RAGON_CODE_BIN") {
        Some(path) => ragon_safegit::programs::chosen(&path, std::path::Path::new(".")).ok()?,
        // On Windows `ragon.exe` is not a link but the installed file itself (install.ps1 puts
        // its folder on PATH), so `ragon-code.exe` is its sibling.
        None if cfg!(windows) => std::env::current_exe().ok()?.with_file_name("ragon-code.exe"),
        None => bundled_index("ragon-code")?,
    };
    path.is_file().then_some(path)
}

/// A bundled Unix index, with the build-managed path as a fallback.
pub(crate) fn bundled_index(name: &str) -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .map(|exe| crate::uninstall::resolved_exe(&exe).with_file_name(name))
        .filter(|sibling| sibling.is_file())
        .or_else(|| ragon_node_locator::home_dir().map(|home| home.join(".local/share/dreamference/ragon/bin").join(name)))
}

/// The name of the MCP server in Codex's configuration. Its tools reach the model under their own
/// names, `code_def`, `code_search`, … (patch 0020 and `ragon-rs/tools`).
pub const MCP_SERVER: &str = "ragon_code";

/// Environment variables `ragon-code mcp` must see. Codex starts an MCP server with a short
/// allow-list (`HOME`, `PATH`, …), not with its own environment, and these say where the
/// repository, its index and the configuration are when they are not in their default places
/// (a SWE-bench container mounts the index and names it this way).
const FORWARDED_ENV: &[&str] = &[
    "RAGON_CODE_ROOT",
    "RAGON_CODE_STATE_DIR",
    "RAGON_CODE_GRAPH_DB",
    "RAGON_CODE_PROJECT",
    "RAGON_CODE_TOOLS_DIR",
    "RAGON_CODE_INDEXERS_DIR",
    "RAGON_CODE_LAYERS",
    "CODEX_HOME",
    "DREAMFERENCE_CONFIG_PATH",
    "DREAMFERENCE_VLLM_HOST",
];

/// How long the first request of a session waits for MCP servers still starting, in place of
/// Codex's 1 s default (`mcp_optional_startup_grace_ms`). Codex leaves an optional server out of
/// the tool list when it is not up by then, and keeps it out for that first request's turn: on a
/// busy GB10 (three SWE-bench containers starting at once) `ragon-code mcp` was not up
/// within that second, the model's `code_search` came back "unsupported call", and it used grep for
/// the rest of the task. The wait ends as soon as the servers are up, so a fast start costs nothing;
/// `required = true` would wait too, but makes a server that fails to start end the session.
pub const STARTUP_GRACE_MS: u64 = 15_000;

/// The sentence of Codex's prompt that teaches the search habit ([`search_habit`]).
pub const RG_SENTENCE: &str = "- When you search for text or files, you reach first for `rg` or `rg --files`; they are much faster than alternatives like `grep`. If `rg` is unavailable, you use the next best tool without fuss.";

/// Whether the index is offered as tools: `DREAMFERENCE_RAGON_CODE_TOOLS`, then
/// `ragon_code_tools` in the config file, then on. Off leaves the shell commands and their
/// prompt block, as earlier.
pub fn tools_enabled() -> bool {
    if let Ok(setting) = std::env::var("DREAMFERENCE_RAGON_CODE_TOOLS")
        && !setting.is_empty()
    {
        return !matches!(setting.to_lowercase().as_str(), "0" | "false" | "no" | "off");
    }
    crate::config_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.parse::<toml::Table>().ok())
        .and_then(|table| table.get("ragon_code_tools")?.as_bool())
        .unwrap_or(true)
}

/// Adds the arguments that make Codex start `ragon-code mcp` for this session.
///
/// Arguments, not `config.toml`: the file is shared by every session, and whether a repository
/// has an index is a fact about one of them. A `-c mcp_servers.ragon_code…` of the user's own
/// wins: nothing is added then.
pub fn with_tools(args: Vec<OsString>) -> Vec<OsString> {
    let Some(binary) = binary() else { return args };
    let key = format!("mcp_servers.{MCP_SERVER}.");
    if args.iter().any(|arg| arg.to_string_lossy().contains(&key)) {
        return args;
    }
    let quoted = |text: &str| toml::Value::String(text.to_string()).to_string();
    let forwarded: Vec<String> = FORWARDED_ENV.iter().map(|name| quoted(name)).collect();
    let mut settings = vec![
        format!("{key}command={}", quoted(&binary.to_string_lossy())),
        format!("{key}args=[\"mcp\"]"),
        format!("{key}env_vars=[{}]", forwarded.join(", ")),
    ];
    if !args.iter().any(|arg| arg.to_string_lossy().contains("mcp_optional_startup_grace_ms")) {
        settings.push(format!("mcp_optional_startup_grace_ms={STARTUP_GRACE_MS}"));
    }
    let mut args = args.into_iter();
    let mut out: Vec<OsString> = args.next().into_iter().collect();
    for setting in settings {
        out.extend(["-c".into(), OsString::from(setting)]);
    }
    out.extend(args);
    out
}

/// Rewrites the one sentence of Codex's prompt that says what to search with.
///
/// It tells the model to "reach first for `rg`" for text *or files*, which is the habit that kept
/// the index unused; and `rg` is not installed on a GB10 or in a SWE-bench image, so every
/// session also began with a command that failed. `index` is how the index is reached (the
/// `code_*` tools, or `ragon-code`), or None when the repository has none.
pub fn search_habit(prompt: &str, index: Option<&str>, rg_installed: bool) -> String {
    let text = if rg_installed {
        "you use `rg` or `rg --files`; they are much faster than alternatives like `grep`. If `rg` is unavailable, you use the next best tool without fuss."
    } else {
        "you use `grep -rn` and `find`: `rg` is not installed on this machine."
    };
    let sentence = match index {
        Some(index) => format!(
            "- When you look for code (where something is defined, used or called, or which code does something), you reach first for {index}; the Code navigation section says how. For text that is not code, and for files, {text}"
        ),
        None if rg_installed => return prompt.to_string(),
        None => format!("- When you search for text or files, {text}"),
    };
    prompt.replacen(RG_SENTENCE, &sentence, 1)
}

/// How the tools are named to the model in the rewritten sentence.
pub const TOOLS_NAME: &str = "the `code_*` tools";

/// How a prompt block says the index is reached: the tools, the shell command, or None when
/// there is no block or the index is still being built (its block says to use `rg` until then).
pub fn named_in(block: &str) -> Option<&'static str> {
    if !block.contains("# Code navigation") || block.contains("is being built") {
        None
    } else if block.contains("`code_*` tools") {
        Some(TOOLS_NAME)
    } else {
        Some("`ragon-code`")
    }
}

/// Whether `rg` is on `PATH`.
pub fn rg_installed() -> bool {
    ragon_safegit::programs::find("rg").is_ok()
}

/// The directory a session works in: `-C`/`--cd` when given (relative to the current directory),
/// else the current directory. What follows `--` is the prompt.
///
/// The index is the repository's there, not the launcher's own directory: a night task or a
/// SWE-bench instance runs `ragon exec -C <tree>` from elsewhere, and asking `ragon-code` in the
/// launcher's directory found no repository, so the session got neither block nor tools (measured
/// 0 of 5 tasks used the index that way, against 12 of 12 started inside the tree).
pub fn session_dir(user_args: &[String]) -> PathBuf {
    let here = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut chosen = None;
    let mut args = user_args.iter().take_while(|arg| *arg != "--");
    while let Some(arg) = args.next() {
        if arg == "-C" || arg == "--cd" {
            chosen = args.next().cloned();
        } else if let Some(value) = arg.strip_prefix("--cd=") {
            chosen = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("-C").filter(|rest| !rest.is_empty()) {
            chosen = Some(value.to_string());
        }
    }
    chosen.map_or(here.clone(), |dir| here.join(dir))
}

/// Starts the session process and returns the prompt block (empty when there is none), both for
/// the repository at `dir`. With `tools`, the block names the `code_*` tools instead of the shell
/// commands.
pub fn start_and_prompt_block(tools: bool, dir: &std::path::Path) -> String {
    start_on(std::env::consts::OS, tools, dir)
}

/// [`start_and_prompt_block`] on the named system, so each system's diagnostics can be tested on one.
fn start_on(os: &str, tools: bool, dir: &std::path::Path) -> String {
    let Some(binary) = binary() else { return String::new() };
    // Its own process group, so Ctrl-C in the TUI does not reach it; it exits with this process.
    let Ok(mut command) = ragon_safegit::programs::given(&binary) else {
        helper_failed("could not prepare the session process");
        return String::new();
    };
    command
        .args(["session", "--parent-pid", &std::process::id().to_string()])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // The gate's bearer, from the active entry of auth.json (AUTH §14.5); no password is asked.
    if let Some((name, value)) = crate::auth::child_env() {
        command.env(name, value);
    }
    // A node at its overlay name was proven by this process and is bound here; the helper has no
    // binding of its own and speaks plain HTTP to what it is given, so it gets the https URL (which
    // it does not use) instead of the name it would reach as it is (REMOTE_ACCESS §16.4.1).
    if let Some(bound) = crate::proxy::overlay_binding() {
        command.env("DREAMFERENCE_VLLM_HOST", bound.base_url());
    }
    #[cfg(unix)]
    command.configure(|command| {
        std::os::unix::process::CommandExt::process_group(command, 0);
    });
    #[cfg(windows)]
    command.configure(|command| {
        std::os::windows::process::CommandExt::creation_flags(command, crate::DETACHED_PROCESS_FLAGS);
    });
    let mut session = command.spawn();
    let block = block_from(&binary, tools, dir);
    // Off Linux the helper refuses `session` by design; prompt-block still reports a broken one.
    let session_counts = os == "linux";
    let failed = match (&block, &mut session) {
        (Err(reason), _) => Some(reason.clone()),
        (Ok(_), Err(_)) => Some("could not start the session process".to_string()),
        (Ok(_), Ok(child)) => child
            .try_wait()
            .is_ok_and(|status| session_counts && status.is_some_and(|status| !status.success()))
            .then(|| "session process exited unsuccessfully".to_string()),
    };
    if let Some(reason) = failed {
        helper_failed(&reason);
    }
    if let Ok(mut child) = session {
        // The session normally lives as long as the launcher. Reap it off the launch path. By then the TUI may
        // have the screen, so a later failure goes to the log and not to stderr.
        std::thread::spawn(move || {
            if !child.wait().is_ok_and(|status| status.success()) && session_counts {
                tracing::warn!("code index session process exited unsuccessfully");
            }
        });
    }
    block.unwrap_or_default()
}

/// The prompt block alone, starting nothing: what `ragon prompt show` appends.
pub fn prompt_block(tools: bool, dir: &std::path::Path) -> String {
    let Some(binary) = binary() else { return String::new() };
    block_from(&binary, tools, dir).unwrap_or_else(|reason| {
        helper_failed(&reason);
        String::new()
    })
}

fn helper_failed(reason: &str) {
    eprintln!("ragon: code index helper failed: {reason}");
}

/// The last line of a helper's own error, short and without control characters: it goes to the terminal.
fn last_line(stderr: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stderr);
    let line = text.lines().rev().map(str::trim).find(|line| !line.is_empty())?;
    Some(line.chars().filter(|c| !c.is_control()).take(200).collect())
}

fn block_from(binary: &std::path::Path, tools: bool, dir: &std::path::Path) -> Result<String, String> {
    let mut prompt_block = ragon_safegit::programs::given(binary)
        .map_err(|_| "could not prepare the prompt command")?;
    prompt_block.arg("prompt-block").current_dir(dir);
    if tools {
        prompt_block.arg("--tools");
    }
    let output = prompt_block.stdin(Stdio::null()).stderr(Stdio::piped()).output()
        .map_err(|_| "could not run the prompt command")?;
    if !output.status.success() {
        return Err(match last_line(&output.stderr) {
            Some(line) => format!("prompt command exited unsuccessfully: {line}"),
            None => "prompt command exited unsuccessfully".to_string(),
        });
    }
    let block = String::from_utf8_lossy(&output.stdout);
    let block = block.trim();
    Ok(if block.is_empty() { String::new() } else { format!("\n\n{block}\n") })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests that set `RAGON_CODE_BIN` take turns: tests run in parallel and the environment
    /// is the process's.
    static BIN_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(unix)]
    #[test]
    fn custom_release_install_finds_index_siblings() {
        use std::{fs, os::unix::fs::symlink, process::Command};

        if let Some(expected) = std::env::var_os("RAGON_TEST_INDEX_LOCATION") {
            let expected = PathBuf::from(expected);
            assert_eq!(binary(), Some(expected.join("ragon-code")));
            if cfg!(target_os = "linux") {
                assert_eq!(crate::docs_index::binary(), Some(expected.join("ragon-docs")));
            }
            return;
        }

        let exe = std::env::current_exe().unwrap();
        let fixture = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
        let root = fixture.path().canonicalize().unwrap();
        // The re-executed test must stay under the isolated case's home.
        let child_home = tempfile::tempdir_in(std::env::var_os("HOME").unwrap()).unwrap();
        let home = child_home.path();
        let fallback = home.join(".local/share/dreamference/ragon/bin");
        let install = root.join("custom");
        let links = root.join("links");
        let overrides = root.join("overrides");
        for dir in [&fallback, &install, &links, &overrides] {
            fs::create_dir_all(dir).unwrap();
            for binary in ["ragon-code", "ragon-docs"] {
                fs::write(dir.join(binary), "").unwrap();
            }
        }
        fs::hard_link(&exe, install.join("ragon")).unwrap();
        symlink(install.join("ragon"), links.join("ragon")).unwrap();

        let check = |expected: &std::path::Path, explicit: bool| {
            let mut child = Command::new(links.join("ragon"));
            child.args(["--exact", "code_index::tests::custom_release_install_finds_index_siblings", "--include-ignored"])
                .env("HOME", home)
                .env("RAGON_TEST_INDEX_LOCATION", expected)
                .env_remove("RAGON_CODE_BIN")
                .env_remove("RAGON_DOCS_BIN");
            if explicit {
                child.env("RAGON_CODE_BIN", overrides.join("ragon-code"));
                child.env("RAGON_DOCS_BIN", overrides.join("ragon-docs"));
            }
            let out = child.output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
        };
        check(&install, false);
        check(&overrides, true);
        for binary in ["ragon-code", "ragon-docs"] {
            fs::remove_file(install.join(binary)).unwrap();
        }
        check(&fallback, false);
    }

    #[test]
    fn without_ragon_code_nothing_starts_and_no_block_is_added() {
        let _turn = BIN_ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // SAFETY: tests in this module are the only readers of RAGON_CODE_BIN.
        unsafe { std::env::set_var("RAGON_CODE_BIN", "/nonexistent/ragon-code") };
        assert_eq!(binary(), None);
        assert_eq!(start_and_prompt_block(true, std::path::Path::new(".")), "");
        // No binary, no tools: the arguments are returned as they came.
        let args: Vec<OsString> = vec!["ragon".into(), "exec".into()];
        assert_eq!(with_tools(args.clone()), args);
        unsafe { std::env::remove_var("RAGON_CODE_BIN") };
    }

    /// What a launch on `os` prints with a helper whose `session` and `prompt-block` run these shell lines. The
    /// launch is a process of its own that lives on for a second, as a session does after its prompt is made.
    #[cfg(unix)]
    fn launch_prints(os: &str, session: &str, prompt_block: &str) -> String {
        use std::os::unix::fs::PermissionsExt;

        let fixture = tempfile::tempdir().unwrap();
        let helper = fixture.path().join("ragon-code");
        std::fs::write(
            &helper,
            format!("#!/bin/sh\ncase \"$1\" in\nsession) {session} ;;\nprompt-block) {prompt_block} ;;\nesac\n"),
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
        // The case of its own, or the test wrapper (test_home.rs) starts it again without these variables.
        let launch = "code_index::tests::launch_in_its_own_process";
        let case = fixture.path().join("test-case");
        std::fs::write(&case, launch).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", launch, "--include-ignored", "--nocapture"])
            .env("HOME", fixture.path())
            .env("RAGON_TEST_CASE_FILE", &case)
            .env("RAGON_TEST_LAUNCH_OS", os)
            .env("RAGON_CODE_BIN", &helper)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(fixture.path().join("launched").exists(), "the launch ran: {}", String::from_utf8_lossy(&out.stdout));
        let printed = String::from_utf8_lossy(&out.stderr);
        printed.lines().filter(|line| line.contains("code index helper")).collect::<Vec<_>>().join("\n")
    }

    /// The launch [`launch_prints`] looks at; on its own it does nothing.
    #[cfg(unix)]
    #[test]
    fn launch_in_its_own_process() {
        let Ok(os) = std::env::var("RAGON_TEST_LAUNCH_OS") else { return };
        start_on(&os, false, std::path::Path::new("."));
        std::fs::write(std::path::Path::new(&std::env::var_os("HOME").unwrap()).join("launched"), "").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(1));
    }

    #[cfg(unix)]
    #[test]
    fn a_session_refused_off_linux_is_not_a_failed_helper() {
        // The prompt block comes later than the refusal, so the refusal is known when the launch goes on.
        for os in ["macos", "windows"] {
            assert_eq!(launch_prints(os, "exit 1", "sleep 0.3; echo block"), "", "{os}");
            assert!(launch_prints(os, "exit 1", "exit 3").contains("prompt command exited unsuccessfully"), "{os}");
        }
        assert_eq!(
            launch_prints("linux", "exit 1", "sleep 0.3; echo block"),
            "ragon: code index helper failed: session process exited unsuccessfully"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_session_that_dies_later_prints_nothing_over_the_screen() {
        assert_eq!(launch_prints("linux", "sleep 0.3; exit 1", "echo block"), "");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_helper_is_reported_once_with_its_own_last_line() {
        let broken = r"printf 'first\n\033[31mcannot open its index\033[0m\n\n' >&2; exit 3";
        assert_eq!(
            launch_prints("linux", "exit 3", broken),
            "ragon: code index helper failed: prompt command exited unsuccessfully: [31mcannot open its index[0m"
        );
        let long = launch_prints("linux", "exit 3", "printf '%01000d' 7 >&2; exit 3");
        assert!(long.contains(": 000") && long.len() < 300, "{long}");
    }

    #[test]
    fn the_session_directory_follows_dash_c() {
        let here = std::env::current_dir().unwrap_or_default();
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(session_dir(&args(&["exec", "hi"])), here);
        let absolute = if cfg!(windows) { r"C:\srv\tree" } else { "/srv/tree" };
        assert_eq!(session_dir(&args(&["exec", "-C", absolute, "hi"])), std::path::PathBuf::from(absolute));
        assert_eq!(session_dir(&args(&["--cd=sub", "exec"])), here.join("sub"));
        assert_eq!(session_dir(&args(&["-Csub", "exec"])), here.join("sub"));
    }

    #[test]
    fn the_index_is_offered_as_an_mcp_server_for_this_session_only() {
        let _turn = BIN_ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = std::env::temp_dir().join(format!("ragon-code-tools-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap_or_default();
        // With its ending: Windows starts no program by a path without one.
        let binary = dir.join(format!("ragon-code{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&binary, "").unwrap_or_default();
        // SAFETY: tests in this module are the only readers of RAGON_CODE_BIN.
        unsafe { std::env::set_var("RAGON_CODE_BIN", &binary) };
        let out: Vec<String> = with_tools(vec!["ragon".into(), "exec".into(), "hi".into()])
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(out[0], "ragon");
        assert_eq!(out[1], "-c");
        assert_eq!(out[2], format!("mcp_servers.ragon_code.command={}", toml::Value::String(binary.display().to_string())));
        assert_eq!(out[4], "mcp_servers.ragon_code.args=[\"mcp\"]");
        assert!(out[6].starts_with("mcp_servers.ragon_code.env_vars=[\"RAGON_CODE_ROOT\", "), "{}", out[6]);
        assert_eq!(out[8], format!("mcp_optional_startup_grace_ms={STARTUP_GRACE_MS}"));
        assert_eq!(&out[9..], ["exec", "hi"]);
        // Each value is TOML, which is what Codex parses a `-c` value as.
        for setting in [&out[2], &out[4], &out[6], &out[8]] {
            let (_, value) = setting.split_once('=').unwrap_or_default();
            assert!(format!("v = {value}").parse::<toml::Table>().is_ok(), "{setting}");
        }
        // The user's own setting for the server wins.
        let own: Vec<OsString> = vec!["ragon".into(), "-c".into(), "mcp_servers.ragon_code.enabled=false".into()];
        assert_eq!(with_tools(own.clone()), own);
        // So does the user's own grace.
        let grace: Vec<String> = with_tools(vec!["ragon".into(), "-c".into(), "mcp_optional_startup_grace_ms=0".into()])
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(grace.iter().filter(|arg| arg.contains("mcp_optional_startup_grace_ms")).count(), 1);
        unsafe { std::env::remove_var("RAGON_CODE_BIN") };
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_search_sentence_names_the_index_and_the_truth_about_rg() {
        // The sentence must still be in Codex's prompt: a Codex bump that rewords it fails here,
        // not silently in every session.
        let prompt = crate::base_instructions();
        assert_eq!(prompt.matches(RG_SENTENCE).count(), 1, "Codex's prompt no longer has the `rg` sentence");
        let with_tools = search_habit(&prompt, Some(TOOLS_NAME), false);
        assert!(!with_tools.contains("reach first for `rg`"));
        assert!(with_tools.contains("you reach first for the `code_*` tools; the Code navigation section says how."));
        assert!(with_tools.contains("you use `grep -rn` and `find`: `rg` is not installed on this machine."));
        // No index and `rg` installed: Codex's sentence stands.
        assert_eq!(search_habit(&prompt, None, true), prompt);
        // No index, no `rg`: the sentence stops promising a tool that is not there.
        let plain = search_habit(&prompt, None, false);
        assert!(plain.contains("- When you search for text or files, you use `grep -rn` and `find`"));
        // Which wording a block calls for.
        assert_eq!(named_in(""), None);
        assert_eq!(named_in("# Code navigation\n\nA code index for this repository is being built."), None);
        assert_eq!(named_in("# Code navigation\n\nbehind the `code_*` tools"), Some(TOOLS_NAME));
        assert_eq!(named_in("# Code navigation\n\n`ragon-code def`"), Some("`ragon-code`"));
    }

    #[test]
    fn the_last_directory_flag_wins() {
        let here = std::env::current_dir().unwrap_or_default();
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(session_dir(&args(&["-C", "a", "--cd", "b"])), here.join("b"));
        assert_eq!(session_dir(&args(&["--cd=a", "-Cb"])), here.join("b"));
        assert_eq!(session_dir(&args(&["exec", "-Ca", "--", "-Cb"])), here.join("a"), "a prompt is no flag");
    }

    #[test]
    fn a_directory_flag_without_a_value_leaves_the_current_directory() {
        let here = std::env::current_dir().unwrap_or_default();
        let args = |words: &[&str]| words.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(session_dir(&args(&["exec", "-C"])), here);
        assert_eq!(session_dir(&[]), here);
    }

    #[test]
    fn a_block_without_the_heading_or_still_building_names_no_index() {
        assert_eq!(named_in("use the `code_*` tools"), None);
        assert_eq!(named_in("# Code navigation\n\nis being built; the `code_*` tools come later"), None);
    }

    #[test]
    fn a_prompt_without_the_rg_sentence_is_returned_whole_whatever_the_index() {
        for index in [None, Some(TOOLS_NAME)] {
            let out = search_habit("a prompt with no such sentence", index, true);
            assert!(out.starts_with("a prompt with no such sentence"));
        }
        assert_eq!(search_habit("unrelated", None, true), "unrelated");
    }

    #[test]
    fn a_binary_that_is_a_folder_or_missing_is_not_a_binary() {
        let _turn = BIN_ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // SAFETY: tests in this module are the only readers of RAGON_CODE_BIN.
        unsafe { std::env::set_var("RAGON_CODE_BIN", std::env::temp_dir()) };
        assert_eq!(binary(), None);
        unsafe { std::env::remove_var("RAGON_CODE_BIN") };
    }

    #[test]
    fn a_session_that_already_configures_the_server_gets_no_second_copy() {
        let _turn = BIN_ENV.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let file = std::env::temp_dir().join(format!("ragon-code-bin-{}{}", std::process::id(), std::env::consts::EXE_SUFFIX));
        std::fs::write(&file, "").unwrap();
        // SAFETY: tests in this module are the only readers of RAGON_CODE_BIN.
        unsafe { std::env::set_var("RAGON_CODE_BIN", &file) };
        let own: Vec<OsString> = vec!["ragon".into(), "-c".into(), format!("mcp_servers.{MCP_SERVER}.command=\"x\"").into()];
        assert_eq!(with_tools(own.clone()), own);
        let fresh = with_tools(vec!["ragon".into(), "exec".into()]);
        assert_eq!(fresh.first().and_then(|a| a.to_str()), Some("ragon"));
        assert_eq!(fresh.last().and_then(|a| a.to_str()), Some("exec"));
        let text: Vec<String> = fresh.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(text.iter().filter(|a| a.starts_with("mcp_optional_startup_grace_ms=")).count(), 1);
        unsafe { std::env::remove_var("RAGON_CODE_BIN") };
        let _ = std::fs::remove_file(&file);
    }
}
