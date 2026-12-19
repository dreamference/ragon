//! `ragon advise`: the advisor hooks and the by-hand question (specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md
//! section 3). The logic is the `ragon-advise` crate; this file reads stdin and the environment and adds
//! the compaction ledger to the packet.
//!
//! `ragon advise --hook <PostToolUse|Stop>` is a hook command: JSON on stdin, JSON on stdout, exit 0
//! always, so a failing advisor never shows up in a session. `ragon advise "<question>"` asks once.

use std::io::Read;
use std::path::Path;

const USAGE: &str = "Usage: ragon advise --hook <PostToolUse|Stop> (a Codex hook: JSON on stdin) | ragon advise --status | ragon advise \"<question>\"";

pub fn run_cli(args: &[String]) -> i32 {
    let env = ragon_advise::Env::from_process();
    match args.first().map(String::as_str) {
        Some("--hook") => {
            let Some(event) = args.get(1).and_then(|name| ragon_advise::Event::parse(name)) else {
                eprintln!("{USAGE}");
                return 2;
            };
            let mut input = String::new();
            if std::io::stdin().read_to_string(&mut input).is_err() {
                return 0;
            }
            let ledger = |rollout: &str, cwd: &Path| {
                let status = crate::ledger::git_status(cwd);
                crate::ledger::Ledger::from_rollout(rollout, cwd, status.as_deref()).render()
            };
            if let Some(answer) = ragon_advise::run_hook(event, &input, &env, &ledger) {
                println!("{answer}");
            }
            0
        }
        Some("--status") => {
            println!("{}", status(&env));
            0
        }
        Some(question) if !question.starts_with("--") => {
            let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
            match ragon_advise::ask(&env, &args.join(" "), &cwd) {
                Ok(advice) => {
                    println!("{advice}");
                    0
                }
                Err(reason) => {
                    eprintln!("ragon advise: no advice: {reason}");
                    1
                }
            }
        }
        _ => {
            eprintln!("{USAGE}");
            2
        }
    }
}

/// `ragon advise --status`: the resolved advisor node and the level. `RAGON_ADVISOR_NODE` is the
/// user's `advisor.node`, which the launcher exports; the level is the one `Env` carries.
/// Launcher glue: the browse is the real mDNS one, so only the pure parts are tested (tests/resolve.rs).
fn status(env: &ragon_advise::Env) -> String {
    ragon_advise::resolve::status(resolve_now(env).as_ref(), env.level)
}

/// The advisor node this session would use: `RAGON_ADVISOR_NODE` (the user's `advisor.node`), then
/// the remembered node, the paired list, a browse (spec section 2). The node found is remembered.
fn resolve_now(env: &ragon_advise::Env) -> Option<ragon_advise::resolve::Resolved> {
    use ragon_advise::resolve;
    let config = std::env::var("RAGON_ADVISOR_NODE").ok().filter(|v| !v.trim().is_empty());
    let remembered = resolve::recall(&env.home);
    let browse = || -> Vec<resolve::Peer> {
        use crate::node::Browser;
        crate::node::MdnsBrowser
            .browse(None)
            .into_iter()
            .map(|advert| resolve::Peer { name: advert.node.name.clone(), url: advert.node.model_url(), advisor: advert.advisor })
            .collect()
    };
    let inputs = resolve::Inputs { config_node: config.as_deref(), remembered: remembered.as_deref(), paired: &[], browse: &browse };
    let resolved = resolve::resolve(&inputs);
    if let Some(found) = &resolved {
        resolve::remember(&env.home, &found.peer.name);
    }
    resolved
}

/// Registers the advisor hooks for the session about to start (spec section 2: "the main session's
/// launcher registers the hooks") and exports the resolved node as `RAGON_ADVISOR_NODE`, with its
/// model server as `RAGON_ADVISOR_URL` unless the user set one, to Codex and so to the hooks, which
/// then neither re-resolve nor browse. With no advisor resolved, or `advisor.level` off, nothing is
/// registered and the entries of an earlier session are removed (ADV-N2).
pub fn register(codex_home: &Path, interactive: bool) {
    let env = ragon_advise::Env::from_process();
    let resolved = resolve_now(&env);
    let hooks = ragon_advise::resolve::hook_registration(resolved.as_ref(), env.level, "ragon", env.wait.as_secs() + 30);
    let config = codex_home.join("config.toml");
    let has_hooks_json = codex_home.join("hooks.json").is_file();
    if let Ok(exe) = std::env::current_exe() {
        let existing = std::fs::read_to_string(&config).unwrap_or_default();
        let program = crate::compaction::quote_program(&exe.to_string_lossy(), cfg!(windows));
        if let Ok(updated) = with_advisor_hooks(&existing, &config, &program, &hooks, !has_hooks_json)
            && updated != existing
        {
            let _ = crate::write_atomically(&config, updated.as_bytes());
        }
    }
    let Some(found) = resolved.filter(|_| !hooks.is_empty()) else { return };
    // SAFETY: the launcher starts no thread of its own that reads the environment at this point;
    // `ragon delegate` and the remote default make the same kind of export.
    unsafe {
        std::env::set_var("RAGON_ADVISOR_NODE", &found.peer.name);
        if std::env::var_os("RAGON_ADVISOR_URL").is_none_or(|v| v.is_empty()) {
            std::env::set_var("RAGON_ADVISOR_URL", &found.peer.url);
        }
    }
    if interactive {
        crate::notice::say(&format!("advisor: {} ({} consults)", found.peer.name, ragon_advise::resolve::level_name(env.level)));
    }
}

/// `config.toml` text with the advisor's `PostToolUse` and `Stop` groups present as `hooks` says
/// (the entries of `hook_registration`), or absent when `hooks` is empty or `enabled` is false.
pub fn with_advisor_hooks(
    existing: &str,
    config: &Path,
    program: &str,
    hooks: &[serde_json::Value],
    enabled: bool,
) -> anyhow::Result<String> {
    let mut text = existing.to_string();
    for event in ["PostToolUse", "Stop"] {
        let entry = hooks.iter().find(|h| h["event"] == event).filter(|_| enabled);
        let leak = |s: &str| -> &'static str { Box::leak(s.to_string().into_boxed_str()) };
        // The group is recognised by its command ending `--hook <event>`; the matcher is empty.
        let hook = crate::compaction::SessionHook {
            subcommand: "--hook",
            matcher: "",
            timeout: entry.and_then(|h| h["timeout_sec"].as_i64()).unwrap_or(30),
            event: leak(event),
            status_message: leak(entry.and_then(|h| h["statusMessage"].as_str()).unwrap_or("")),
            context_limit: None,
        };
        let command = format!("{program} advise --hook {event}");
        text = crate::compaction::with_session_hook(&text, config, &command, &hook, entry.is_some())?;
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entries() -> Vec<serde_json::Value> {
        ragon_advise::resolve::hook_registration(
            Some(&ragon_advise::resolve::Resolved {
                peer: ragon_advise::resolve::Peer { name: "adv".into(), url: "http://adv:8000".into(), advisor: true },
                source: ragon_advise::resolve::Source::Config,
            }),
            ragon_advise::Level::Auto,
            "ragon",
            1230,
        )
    }

    #[test]
    fn a_resolved_advisor_registers_both_hooks_with_timeout_and_message_and_none_removes_them() {
        let config = Path::new("/tmp/codex/config.toml");
        let on = with_advisor_hooks("model = \"m\"\n", config, "/bin/ragon", &entries(), true).unwrap();
        assert!(on.contains("[[hooks.PostToolUse]]") && on.contains("[[hooks.Stop]]"), "{on}");
        assert!(on.contains("/bin/ragon advise --hook PostToolUse") && on.contains("/bin/ragon advise --hook Stop"), "{on}");
        assert!(on.contains("timeout = 1230") && on.contains("Advisor on adv is reviewing"), "{on}");
        assert!(on.contains("trusted_hash"), "Codex skips a hook nobody trusted: {on}");
        // Registered again: unchanged, no second group.
        assert_eq!(with_advisor_hooks(&on, config, "/bin/ragon", &entries(), true).unwrap(), on);
        // No advisor (ADV-N2), advisor.level off, or hooks.json in use: the entries go.
        for gone in [with_advisor_hooks(&on, config, "/bin/ragon", &[], true), with_advisor_hooks(&on, config, "/bin/ragon", &entries(), false)] {
            let gone = gone.unwrap();
            assert!(!gone.contains("advise --hook") && !gone.contains("Advisor on"), "{gone}");
            assert!(gone.contains("model = \"m\""));
        }
        assert_eq!(with_advisor_hooks("model = \"m\"\n", config, "/bin/ragon", &[], true).unwrap(), "model = \"m\"\n");
        let _ = json!(null);
    }
}
