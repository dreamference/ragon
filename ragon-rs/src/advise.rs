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
    use ragon_advise::setup;
    let started = std::time::Instant::now();
    let first = args.first().map(String::as_str);
    let hook = first == Some("--hook");
    let manual = first.is_some_and(|arg| !arg.starts_with("--"));
    let recorded = setup::state_dir().map(|dir| setup::read(&dir)).unwrap_or_default();
    // A hook compares the setup with what its session was handed at start, so a setup changed since
    // then is not consulted. A by-hand question and `--status` have no session: they take the
    // current setup.
    let current = setup::exports(&recorded);
    let mut env = ragon_advise::Env::from_vars(Some(recorded.clone()), &|name| {
        if !hook && setup::ALL.contains(&name) {
            current.iter().find(|(key, _)| *key == name).map(|(_, value)| value.clone())
        } else {
            std::env::var(name).ok()
        }
    });
    // Air-gap `on` limits a consult to the paired local node. The level is read by the canonical
    // command reader (the thread's own policy, then the root session's, and the seal), exactly as
    // for a command the agent runs, so a child without a policy of its own inherits its parent's
    // restriction. Both entry points, the hook and `ragon advise "<q>"`, take it here (AD1 F3).
    env.airgap = air_gap_on();
    let config = std::env::var("RAGON_ADVISOR_NODE").ok();
    if manual || hook {
        let settings = crate::compaction::dreamference_settings();
        env.set_time_limit(&settings, started);
        env.set_short_context(&settings);
        env.set_effort_rule(&settings);
        bind_record(&mut env, &recorded, config.as_deref(), discover);
    }
    match first {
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
            println!("{}", status(&env, &recorded, config.as_deref(), discover));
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

pub struct PairedAdvisor {
    pub advert: Advert,
    pub pin: PathBuf,
}

/// What one browse found, split by identity: a node whose identity is pinned is paired; the rest
/// are advertisements anyone on the network could make (AD1 F1).
pub struct Discovery {
    pub paired: Vec<PairedAdvisor>,
    pub unpaired: Vec<Advert>,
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

/// True for the address `ragon-admin advisor setup` records: plain http on this machine, no CA.
fn on_this_box(setup: &ragon_advise::setup::Setup) -> bool {
    setup.ca_file.is_empty()
        && ragon_advise::client::parse_url(&setup.url, None)
            .is_some_and(|endpoint| !endpoint.https && ragon_advise::client::is_loopback(&endpoint.host))
}

/// The address, the CA and the paired flag a consult uses all come from ONE record, never from the
/// environment (AD1 F3). The verified setup is that record when it serves on this box: `link.bind`
/// ties its loopback address to the peer the owner paired, and it advertises nothing, so there is
/// nothing to browse for. Any other setup must also be the paired node that resolves now, with the
/// same address and the pin of its own identity; otherwise no address is left to call.
pub fn bind_record(env: &mut ragon_advise::Env, setup: &ragon_advise::setup::Setup, config: Option<&str>, discover: impl FnOnce() -> Discovery) {
    env.paired = false;
    env.ca_file = None;
    env.url = None;
    env.set_up = env.set_up && setup.installed && setup.pair.is_some();
    if !env.set_up {
        return;
    }
    if on_this_box(setup) {
        env.url = Some(setup.url.clone());
        env.paired = true;
        return;
    }
    let found = discover();
    let Some(selected) = bound_peer(&found, setup, &env.home, config) else { return };
    env.url = Some(setup.url.clone());
    env.ca_file = Some(selected.pin.clone());
    env.paired = true;
}

/// The paired node that resolves now, when it is the one the setup recorded: the same address and the
/// pin of its own identity.
fn bound_peer<'a>(found: &'a Discovery, setup: &ragon_advise::setup::Setup, home: &Path, config: Option<&str>) -> Option<&'a PairedAdvisor> {
    let (selected, _) = resolve_among(found, home, config)?;
    let url = selected.advert.node.model_url().replacen("http://", "https://", 1);
    (setup.url == url && Path::new(&setup.ca_file) == selected.pin).then_some(selected)
}

/// The advisor that the setup recorded on this box gives its sessions: this box itself, or the
/// recorded address. None when nothing is set up, when the record does not verify, or on half 1's box,
/// which records no address: it only listens for the link, so there is nothing to ask.
fn recorded_advisor(env: &ragon_advise::Env, setup: &ragon_advise::setup::Setup) -> Option<resolve::Resolved> {
    if !env.set_up || !setup.installed || setup.pair.is_none() {
        return None;
    }
    let address = ragon_advise::client::parse_url(&setup.url, None)?;
    let name = if on_this_box(setup) { "this box".to_string() } else { address.host };
    let peer = Peer { name, url: setup.url.clone(), advisor: true };
    Some(resolve::Resolved { peer, source: Source::Setup })
}

/// `ragon advise --status`: the resolved advisor node, the level and whether a session here asks it.
/// `RAGON_ADVISOR_NODE` is the user's `advisor.node`, which the launcher exports; the level is the
/// one `Env` carries.
///
/// The Advisor set up on this box comes first; it needs no look at the network. At air-gap `on` it
/// never browses: a browse is multicast DNS, and the desktop app runs this command by itself for its
/// "Advisor" line, so nobody asked for those packets (#864). It then names the recorded address, or
/// else what this machine remembers. A consult still looks for its paired node.
///
/// It says that a session asks a node only when [`session_advisor`] would register the hooks for it.
pub fn status(env: &ragon_advise::Env, setup: &ragon_advise::setup::Setup, config: Option<&str>, discover: impl FnOnce() -> Discovery) -> String {
    let recorded = recorded_advisor(env, setup);
    if recorded.is_some() && on_this_box(setup) {
        return resolve::status(recorded.as_ref(), env.level);
    }
    if env.airgap {
        return match recorded {
            Some(_) => resolve::unsearched(&resolve::status(recorded.as_ref(), env.level)),
            None => resolve::status_unsearched(resolve::recall(&env.home).as_deref(), env.level, env.set_up),
        };
    }
    let found = discover();
    let asked = recorded.is_some() && bound_peer(&found, setup, &env.home, config).is_some();
    let resolved = resolve_and_remember(&found, env, config).map(|(resolved, _)| resolved);
    if asked {
        return resolve::status(resolved.as_ref(), env.level);
    }
    let suggestion = if resolved.is_none() {
        found.unpaired.iter().find(|advert| advert.advisor).map(peer)
    } else {
        None
    };
    // A node that resolves is only available: a hook asks the one this box's own setup recorded.
    resolve::status_not_asked(resolved.as_ref(), env.level, suggestion.as_ref(), env.set_up)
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

/// The advisor of the session about to start, and whether to export its name. The recorded setup
/// decides, as it does in the hook itself: without one that this session was handed, or at
/// `advisor.level` off, there is none, also when a paired node advertises an advisor, because its
/// hooks would only answer that the advisor is not set up. The Advisor of this box needs no look at
/// the network. Another box's must be the paired node that resolves now; nobody asked for a browse
/// here, so at air-gap `on` none is sent, the recorded address names it, and the consult looks for it.
fn session_advisor(env: &ragon_advise::Env, setup: &ragon_advise::setup::Setup, config: Option<&str>, discover: impl FnOnce() -> Discovery) -> Option<(resolve::Resolved, bool)> {
    if env.level == ragon_advise::Level::Off {
        return None;
    }
    let recorded = recorded_advisor(env, setup)?;
    if env.airgap || on_this_box(setup) {
        return Some((recorded, false));
    }
    let found = discover();
    bound_peer(&found, setup, &env.home, config)?;
    resolve_and_remember(&found, env, config)
}

/// Registers the advisor hooks for the session about to start (spec section 2: "the main session's
/// launcher registers the hooks") when the setup recorded on this box has an advisor to ask, and
/// exports a paired node's name as `RAGON_ADVISOR_NODE` to Codex and so to the hooks. A consult takes
/// the address, the pin and the paired flag from one record ([`bind_record`]). With no setup recorded,
/// or `advisor.level` off, nothing is registered and the entries of an earlier session are removed (ADV-N2).
pub fn register(codex_home: &Path, interactive: bool, airgap: bool) {
    let recorded = ragon_advise::setup::state_dir().map(|dir| ragon_advise::setup::read(&dir)).unwrap_or_default();
    let mut env = ragon_advise::Env::from_vars(Some(recorded.clone()), &|name| std::env::var(name).ok());
    env.airgap = airgap;
    env.set_time_limit(&crate::compaction::dreamference_settings(), std::time::Instant::now());
    let config_node = std::env::var("RAGON_ADVISOR_NODE").ok();
    let found = session_advisor(&env, &recorded, config_node.as_deref(), discover);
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

/// Hands the session's hooks the advisor's address, CA and paired flag from the setup state alone,
/// and removes inherited ones when the advisor is not set up. An `advise` command starts no session:
/// a hook must see what its own session was handed, to notice a setup changed since (`run_cli`).
pub fn export_setup_env_for(subcommand: Option<&str>) {
    use ragon_advise::setup;
    if subcommand == Some("advise") {
        return;
    }
    let recorded = setup::state_dir().map(|dir| setup::read(&dir)).unwrap_or_default();
    // SAFETY: called once at launcher start, before the session's child processes exist; the
    // variables are read only by `ragon advise` hooks that Codex starts afterwards.
    for name in setup::ALL {
        unsafe { std::env::remove_var(name) };
    }
    for (name, value) in setup::exports(&recorded) {
        unsafe { std::env::set_var(name, value) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::Node;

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

    fn paired_setup(home: &Path, url: &str, id: &str) -> ragon_advise::setup::Setup {
        ragon_advise::setup::Setup {
            installed: true,
            url: url.into(),
            ca_file: home.join(format!("{id}.pem")).to_string_lossy().into_owned(),
            pair: Some("pair-1".into()),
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

        bind_record(&mut env, &paired_setup(home.path(), "https://two.invalid:9443", "device-b"), None, || found);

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
        let on = status(&env, &ragon_advise::setup::Setup::default(), None, discover);
        assert_eq!(browses.get(), 0);
        assert!(on.starts_with("advisor node: advisor-box (remembered from the last session)\n"), "{on}");

        env.airgap = false;
        let off = status(&env, &ragon_advise::setup::Setup::default(), None, discover);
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

        let setup = paired_setup(home.path(), "https://two.invalid:9443", "device-b");
        let (resolved, export) = session_advisor(&env, &setup, None, discover).unwrap();
        assert_eq!((resolved.peer.name.as_str(), export), ("shared", false));
        assert_eq!(resolve::recall(home.path()), None);
        bind_record(&mut env, &setup, None, discover);
        assert_eq!(env.url.as_deref(), Some("https://two.invalid:9443"));
    }

    #[test]
    fn a_session_with_a_paired_setup_asks_the_bound_peer_and_browses_only_at_off() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        let setup = paired_setup(home.path(), "https://one.invalid:9443", "device-a");
        let browses = std::cell::Cell::new(0);
        let discover = || {
            browses.set(browses.get() + 1);
            Discovery { paired: vec![record(home.path(), "device-a", "advisor-box", "one.invalid", true)], unpaired: Vec::new() }
        };

        env.airgap = true;
        let (resolved, export) = session_advisor(&env, &setup, None, discover).unwrap();
        assert_eq!((resolved.peer.name.as_str(), resolved.source, export), ("one.invalid", Source::Setup, false));
        assert_eq!(browses.get(), 0);

        env.airgap = false;
        let (resolved, export) = session_advisor(&env, &setup, None, discover).unwrap();
        assert_eq!((resolved.peer.name.as_str(), resolved.source, export), ("advisor-box", Source::Paired, true));
        assert_eq!(browses.get(), 1);

        // The node that resolves is not the recorded one: another address, or another pin.
        for other in [paired_setup(home.path(), "https://two.invalid:9443", "device-a"), paired_setup(home.path(), "https://one.invalid:9443", "device-b")] {
            assert_eq!(session_advisor(&env, &other, None, discover), None);
        }
        env.level = ragon_advise::Level::Off;
        assert_eq!(session_advisor(&env, &setup, None, || panic!("nothing is looked for at off")), None);
    }

    #[test]
    fn the_status_promises_a_consult_only_where_a_session_registers_its_hooks() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        env.set_up = true;
        let found = || Discovery { paired: vec![record(home.path(), "device-a", "advisor-box", "one.invalid", true)], unpaired: Vec::new() };
        let bound = paired_setup(home.path(), "https://one.invalid:9443", "device-a");
        let setups = [
            bound.clone(),
            paired_setup(home.path(), "https://two.invalid:9443", "device-a"),
            paired_setup(home.path(), "https://one.invalid:9443", "device-b"),
            ragon_advise::setup::Setup { pair: None, ..bound.clone() },
            // Half 1 has no address to ask.
            ragon_advise::setup::Setup { url: String::new(), ca_file: String::new(), ..bound.clone() },
        ];
        for airgap in [false, true] {
            env.airgap = airgap;
            for setup in &setups {
                resolve::remember(home.path(), "advisor-box");
                let asks = session_advisor(&env, setup, None, found);
                let text = status(&env, setup, None, found);
                assert_eq!(text.contains("a session consults it"), asks.is_some(), "{setup:?} airgap {airgap}: {text}");
                assert_eq!(text.contains("a session does not consult it"), asks.is_none(), "{text}");
                assert_eq!(text.contains("not searched"), airgap, "{text}");
                let name = asks.map_or("advisor-box".to_string(), |(resolved, _)| resolved.peer.name);
                assert!(text.starts_with(&format!("advisor node: {name} (")), "{text}");
            }
        }
    }

    #[test]
    fn a_session_with_the_advisor_of_this_box_asks_it_without_a_browse() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        let setup = ragon_advise::setup::Setup { installed: true, url: "http://127.0.0.1:8730".into(), ca_file: String::new(), pair: Some("pair-1".into()) };
        for airgap in [false, true] {
            env.airgap = airgap;
            let (resolved, export) = session_advisor(&env, &setup, None, || panic!("this box is not browsed for")).unwrap();
            assert_eq!((resolved.peer.name.as_str(), resolved.source, export), ("this box", Source::Setup, false));
        }
    }

    #[test]
    fn a_node_that_only_advertises_an_advisor_gives_a_session_none() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        resolve::remember(home.path(), "advisor-box");
        let found = || Discovery { paired: vec![record(home.path(), "device-a", "advisor-box", "one.invalid", true)], unpaired: Vec::new() };
        let bound = paired_setup(home.path(), "https://one.invalid:9443", "device-a");
        let none = [
            ragon_advise::setup::Setup::default(),
            ragon_advise::setup::Setup { installed: false, ..bound.clone() },
            ragon_advise::setup::Setup { pair: None, ..bound.clone() },
            // Half 1 is set up too, and has no address to ask.
            ragon_advise::setup::Setup { url: String::new(), ca_file: String::new(), ..bound.clone() },
        ];
        for airgap in [false, true] {
            env.airgap = airgap;
            for setup in &none {
                assert_eq!(session_advisor(&env, setup, None, found), None, "{setup:?} airgap {airgap}");
            }
        }
        // The session was started under another setup than the recorded one.
        env.set_up = false;
        assert_eq!(session_advisor(&env, &bound, None, found), None);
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
