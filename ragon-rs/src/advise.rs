//! `ragon advise`: the advisor hooks and the by-hand question (specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md
//! section 3). The logic is the `ragon-advise` crate; this file reads stdin and the environment and adds
//! the compaction ledger to the packet.
//!
//! `ragon advise --hook <PostToolUse|Stop>` is a hook command: JSON on stdin, JSON on stdout, exit 0
//! always, so a failing advisor never shows up in a session. `ragon advise "<question>"` asks once.

use std::io::Read;
use std::path::{Path, PathBuf};

use crate::node::Advert;
use ragon_advise::resolve::{self, Peer, Source};

const USAGE: &str = "Usage: ragon advise --hook <PostToolUse|Stop> (a Codex hook: JSON on stdin) | ragon advise --status | ragon advise \"<question>\"";

pub fn run_cli(args: &[String]) -> i32 {
    let started = std::time::Instant::now();
    let mut env = ragon_advise::Env::from_process();
    // Air-gap `on` limits a consult to the paired local node. The level is read by the canonical
    // command reader (the thread's own policy, then the root session's, and the seal), exactly as
    // for a command the agent runs, so a child without a policy of its own inherits its parent's
    // restriction. Both entry points, the hook and `ragon advise "<q>"`, take it here (AD1 F3).
    env.airgap = air_gap_on();
    let consults = match args.first().map(String::as_str) {
        Some("--hook") => true,
        Some(question) => !question.starts_with("--"),
        None => false,
    };
    let config = std::env::var("RAGON_ADVISOR_NODE").ok();
    if consults {
        let settings = limit_wait(&mut env, limit_config().as_deref(), started);
        env.set_short_context(&settings);
        env.set_effort_rule(&settings);
        bind_trusted_record(&mut env, &discover(), config.as_deref());
    }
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
            println!("{}", status(&env, config.as_deref(), &discover));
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

/// Whether air-gap is on for this process, from the canonical reader of a command's level.
pub fn air_gap_on() -> bool {
    ragon_airgapped::resolve_for_command().level == ragon_airgapped::Level::On
}

struct PairedAdvisor {
    advert: Advert,
    pin: PathBuf,
}

/// What one browse found, split by identity: a node whose identity is pinned is paired; the rest
/// are advertisements anyone on the network could make (AD1 F1).
struct Discovery {
    paired: Vec<PairedAdvisor>,
    unpaired: Vec<Advert>,
}

fn discover() -> Discovery {
    use crate::node::Browser;
    let codex_home = ragon_airgapped::codex_home();
    let pin_of = |id: &str| {
        let home = codex_home.as_deref()?;
        Some(crate::auth::pin::path(home, id)).filter(|path| !id.trim().is_empty() && path.is_file())
    };
    let (mut paired, mut unpaired) = (Vec::new(), Vec::new());
    for advert in crate::node::MdnsBrowser.browse(None) {
        match pin_of(&advert.node.node) {
            Some(pin) => paired.push(PairedAdvisor { advert, pin }),
            None => unpaired.push(advert),
        }
    }
    Discovery { paired, unpaired }
}

fn peer(advert: &Advert) -> Peer {
    Peer { name: advert.node.name.clone(), url: advert.node.model_url(), advisor: advert.advisor }
}

fn resolve_among<'a>(found: &'a Discovery, home: &Path, config: Option<&str>) -> Option<(&'a PairedAdvisor, Source)> {
    let remembered = resolve::recall(home);
    let peers: Vec<Peer> = found.paired.iter().map(|record| peer(&record.advert)).collect();
    let (index, source) = resolve::select_paired(&peers, config, remembered.as_deref())?;
    Some((&found.paired[index], source))
}

/// The address, the pinned CA and the paired flag all come from ONE record: the paired node that
/// resolves, with the pin of its own identity. Nothing of them is read from the environment, so a
/// caller cannot pair an address with another node's CA or mark an address paired. With no paired
/// advisor the flag is false and no CA is set: only a loopback address can then be called, and not
/// under air-gap (AD1 F3).
fn bind_trusted_record(env: &mut ragon_advise::Env, found: &Discovery, config: Option<&str>) {
    env.paired = false;
    env.ca_file = None;
    let Some((selected, _)) = resolve_among(found, &env.home, config) else { return };
    env.url = Some(selected.advert.node.model_url().replacen("http://", "https://", 1));
    env.ca_file = Some(selected.pin.clone());
    env.paired = true;
}

/// `ragon advise --status`: the resolved advisor node and the level. `RAGON_ADVISOR_NODE` is the
/// user's `advisor.node`, which the launcher exports; the level is the one `Env` carries.
///
/// At air-gap `on` it never browses: a browse is multicast DNS, and the desktop app runs this
/// command by itself for its "Advisor" line, so nobody asked for those packets (#864). It then says
/// what this machine remembers. A consult still looks for its paired node.
fn status(env: &ragon_advise::Env, config: Option<&str>, discover: &dyn Fn() -> Discovery) -> String {
    if env.airgap {
        return resolve::status_unsearched(resolve::recall(&env.home).as_deref(), env.level);
    }
    let found = discover();
    let resolved = resolve_and_remember(&found, env, config).map(|(resolved, _)| resolved);
    let suggestion = if resolved.is_none() {
        found.unpaired.iter().find(|advert| advert.advisor).map(peer)
    } else {
        None
    };
    resolve::status_with(resolved.as_ref(), env.level, suggestion.as_ref())
}

/// The advisor among the paired nodes, remembered for the next session, and whether its name alone
/// leads back to it. Two paired devices can share a name and a name selects the first of them: such
/// a name is neither remembered nor exported, so a consult selects by the advertisement again.
fn resolve_and_remember(found: &Discovery, env: &ragon_advise::Env, config: Option<&str>) -> Option<(resolve::Resolved, bool)> {
    let (selected, source) = resolve_among(found, &env.home, config)?;
    let peer = peer(&selected.advert);
    let named = resolve_among(found, &env.home, Some(&peer.name)).is_some_and(|(first, _)| std::ptr::eq(first, selected));
    if named {
        resolve::remember(&env.home, &peer.name);
    }
    Some((resolve::Resolved { peer, source }, named))
}

/// The advisor of the session about to start, and whether to export its name. Nobody asked for a
/// browse here, so at air-gap `on` none is sent, as for [`status`]: the remembered node counts, and
/// the consult itself looks for it among the paired nodes. At `advisor.level` off nothing is looked for.
fn session_advisor(env: &ragon_advise::Env, config: Option<&str>, discover: &dyn Fn() -> Discovery) -> Option<(resolve::Resolved, bool)> {
    if env.level == ragon_advise::Level::Off {
        return None;
    }
    if env.airgap {
        let peer = Peer { name: resolve::recall(&env.home)?, url: String::new(), advisor: true };
        return Some((resolve::Resolved { peer, source: Source::Remembered }, false));
    }
    resolve_and_remember(&discover(), env, config)
}

/// The config that decides the time limit. [`crate::config_file`] leaves out one it cannot look at, so
/// the user's own path stands in: [`limit_wait`] then tells a missing file from an unreadable one.
fn limit_config() -> Option<std::path::PathBuf> {
    crate::config_file().or_else(ragon_airgapped::user_config_file)
}

/// Sets the advisor's time limit from the Dreamference config at `config` and returns its settings. A
/// config that cannot be read keeps the wait without a limit: it may hold the line that turns it off.
fn limit_wait(env: &mut ragon_advise::Env, config: Option<&Path>, started: std::time::Instant) -> toml::Table {
    let settings = crate::compaction::settings_from(config);
    if let Some(settings) = &settings {
        env.set_time_limit(settings, started);
    }
    settings.unwrap_or_default()
}

/// Registers the advisor hooks for the session about to start (spec section 2: "the main session's
/// launcher registers the hooks") and exports the resolved node's name as `RAGON_ADVISOR_NODE` to
/// Codex and so to the hooks. Its address is not exported: a consult takes the address, the pin and
/// the paired flag from one record ([`bind_trusted_record`]). With no advisor resolved, or
/// `advisor.level` off, nothing is registered and the entries of an earlier session are removed (ADV-N2).
pub fn register(codex_home: &Path, interactive: bool, airgap: bool) {
    let mut env = ragon_advise::Env::from_process();
    env.airgap = airgap;
    limit_wait(&mut env, limit_config().as_deref(), std::time::Instant::now());
    let config_node = std::env::var("RAGON_ADVISOR_NODE").ok();
    let found = session_advisor(&env, config_node.as_deref(), &discover);
    let hooks = resolve::hook_registration(found.as_ref().map(|(resolved, _)| resolved), env.level, "ragon", env.hook_timeout_secs());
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
    let Some((resolved, export)) = found.filter(|_| !hooks.is_empty()) else { return };
    if export {
        // SAFETY: the launcher starts no thread of its own that reads the environment at this point;
        // `ragon delegate` and the remote default make the same kind of export.
        unsafe { std::env::set_var("RAGON_ADVISOR_NODE", &resolved.peer.name) };
    }
    if interactive {
        crate::notice::say(&format!("advisor: {} ({} consults)", resolved.peer.name, resolve::level_name(env.level)));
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
    use crate::node::Node;

    #[test]
    fn a_config_that_cannot_be_read_keeps_the_wait_without_a_limit() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        let limited = |path: Option<&Path>| {
            let mut env = ragon_advise::Env::from_process();
            env.wait = std::time::Duration::from_secs(1200);
            limit_wait(&mut env, path, std::time::Instant::now());
            env.hook_timeout_secs() == 120
        };
        assert!(limited(None), "no config");
        assert!(limited(Some(&config)), "a config that is not there");
        for (bytes, expected) in [
            (&b"[features]\nother = true\n"[..], true),
            (b"\xef\xbb\xbf[features]\nadvisor_time_limit = false\n", false),
            (b"[features]\nadvisor_time_limit = false\n[", false),
            (b"[features]\nadvisor_time_limit = true\n[", false),
            (b"[features]\nother = true\n# \xff", false),
        ] {
            std::fs::write(&config, bytes).unwrap();
            assert_eq!(limited(Some(&config)), expected, "{}", String::from_utf8_lossy(bytes));
        }
        std::fs::remove_file(&config).unwrap();
        std::fs::create_dir(&config).unwrap();
        assert!(!limited(Some(&config)), "a folder cannot be read");
    }

    fn record(home: &Path, id: &str, name: &str, address: &str, advisor: bool) -> PairedAdvisor {
        PairedAdvisor {
            advert: Advert {
                node: Node {
                    node: id.into(),
                    name: name.into(),
                    address: address.into(),
                    model_port: 9443,
                    ..Node::default()
                },
                advisor,
                ..Advert::default()
            },
            pin: home.join(format!("{id}.pem")),
        }
    }

    #[test]
    fn binds_the_selected_advisor_when_paired_devices_share_a_name() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        let found = Discovery {
            paired: vec![
                record(home.path(), "device-a", "shared", "one.invalid", false),
                record(home.path(), "device-b", "shared", "two.invalid", true),
            ],
            unpaired: Vec::new(),
        };

        bind_trusted_record(&mut env, &found, None);

        assert_eq!(
            (env.paired, env.url.as_deref(), env.ca_file.as_deref()),
            (true, Some("https://two.invalid:9443"), Some(home.path().join("device-b.pem").as_path()))
        );
    }

    #[test]
    fn the_status_browses_the_network_at_off_and_never_at_on() {
        let home = std::env::temp_dir().join(format!("ragon-advise-status-{}", std::process::id()));
        resolve::remember(&home, "advisor-box");
        let browses = std::cell::Cell::new(0);
        let discover = || {
            browses.set(browses.get() + 1);
            Discovery { paired: Vec::new(), unpaired: Vec::new() }
        };
        let mut env = ragon_advise::Env::from_process();
        env.home = home.clone();

        env.airgap = true;
        let on = status(&env, None, &discover);
        assert_eq!(browses.get(), 0);
        assert!(on.starts_with("advisor node: advisor-box (remembered from the last session)\n"), "{on}");

        env.airgap = false;
        let off = status(&env, None, &discover);
        assert_eq!(browses.get(), 1);
        assert!(off.starts_with("advisor node: none\n"), "{off}");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_shared_name_is_neither_remembered_nor_exported_so_the_consult_finds_the_same_advisor() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        let discover = || Discovery {
            paired: vec![
                record(home.path(), "device-a", "shared", "one.invalid", false),
                record(home.path(), "device-b", "shared", "two.invalid", true),
            ],
            unpaired: Vec::new(),
        };

        let (resolved, export) = session_advisor(&env, None, &discover).unwrap();
        assert_eq!((resolved.peer.name.as_str(), export), ("shared", false));
        assert_eq!(resolve::recall(home.path()), None);
        bind_trusted_record(&mut env, &discover(), None);
        assert_eq!(env.url.as_deref(), Some("https://two.invalid:9443"));
    }

    #[test]
    fn a_session_start_browses_at_off_and_uses_the_remembered_advisor_at_on() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        let browses = std::cell::Cell::new(0);
        let discover = || {
            browses.set(browses.get() + 1);
            Discovery { paired: vec![record(home.path(), "device-a", "advisor-box", "one.invalid", true)], unpaired: Vec::new() }
        };

        env.airgap = true;
        assert_eq!(session_advisor(&env, None, &discover), None);
        assert_eq!(browses.get(), 0);

        env.airgap = false;
        let (resolved, export) = session_advisor(&env, None, &discover).unwrap();
        assert_eq!((resolved.peer.name.as_str(), resolved.source, export), ("advisor-box", Source::Paired, true));
        assert_eq!(browses.get(), 1);

        env.airgap = true;
        let (resolved, export) = session_advisor(&env, None, &discover).unwrap();
        assert_eq!((resolved.peer.name.as_str(), resolved.source, export), ("advisor-box", Source::Remembered, false));
        env.airgap = false;
        env.level = ragon_advise::Level::Off;
        assert_eq!(session_advisor(&env, None, &discover), None);
        assert_eq!(browses.get(), 1);
    }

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
    }
}
