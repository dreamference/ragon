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
use ragon_advise::search::{self, Search};

const USAGE: &str = "Usage: ragon advise --hook <PostToolUse|Stop> (a Codex hook: JSON on stdin) | ragon advise --status | ragon advise \"<question>\"";

/// Set for the `ragon advise --status` that a start runs beside the session. A variable, because the
/// app's egress check knows the node search by exactly those arguments.
const BESIDE_A_SESSION: &str = "RAGON_ADVISOR_SEARCH_BESIDE_SESSION";

pub fn run_cli(args: &[String]) -> i32 {
    let started = std::time::Instant::now();
    let mut env = ragon_advise::Env::from_process();
    // Air-gap `on` limits a consult to the paired local node. The level is read by the canonical
    // command reader (the thread's own policy, then the root session's, and the seal), exactly as
    // for a command the agent runs, so a child without a policy of its own inherits its parent's
    // restriction. Both entry points, the hook and `ragon advise "<q>"`, take it here (AD1 F3).
    env.airgap = air_gap_on();
    let settings = settings_now();
    let config = apply_config(&mut env, &settings, |name| std::env::var(name).ok());
    env.set_time_limit(&settings, started);
    env.set_short_context(&settings);
    env.set_effort_rule(&settings);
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
            if let Some(answer) = answer_hook(event, &input, &env, config.as_deref(), &discover) {
                println!("{answer}");
            }
            0
        }
        Some("--status") => {
            // The search beside a session prints nothing, and ends at once while another one runs.
            let _running = if std::env::var_os(BESIDE_A_SESSION).is_some() {
                let Some(running) = search::hold(&env.home) else { return 0 };
                Some(running)
            } else {
                None
            };
            println!("{}", status(&env, config.as_deref(), &discover));
            0
        }
        Some(question) if !question.starts_with("--") => {
            bind_trusted_record(&mut env, &discover(), config.as_deref());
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

/// The Dreamference settings, with the user's own `[advisor]` keys where the file chosen for this
/// folder does not set them.
fn settings_now() -> toml::Table {
    let chosen = crate::compaction::dreamference_settings();
    let from_repository = crate::config_file().as_deref().is_some_and(crate::is_repository_config);
    let user = ragon_airgapped::user_config_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.parse::<toml::Table>().ok())
        .unwrap_or_default();
    with_user_advisor(chosen, from_repository, &user)
}

/// A key of `[advisor]`; a blank value is no value.
fn advisor_key<'a>(settings: &'a toml::Table, key: &str) -> Option<&'a str> {
    settings.get("advisor")?.get(key)?.as_str().filter(|text| !text.trim().is_empty())
}

/// `chosen` with `[advisor]` merged key by key over the user's file. A repository's own file may ask
/// for less than the user allows, never for more: it cannot undo the user's `off`.
fn with_user_advisor(mut chosen: toml::Table, from_repository: bool, user: &toml::Table) -> toml::Table {
    let rank = |level: &str| match resolve::parse_level(Some(level)) {
        ragon_advise::Level::Off => 0,
        ragon_advise::Level::Verdict => 1,
        ragon_advise::Level::Auto => 2,
    };
    let level = match (advisor_key(&chosen, "level"), advisor_key(user, "level")) {
        (Some(repository), Some(user)) if from_repository && rank(user) < rank(repository) => Some(user),
        (chosen, user) => chosen.or(user),
    };
    let node = advisor_key(&chosen, "node").or_else(|| advisor_key(user, "node"));
    let advisor: toml::Table = [("level", level), ("node", node)]
        .into_iter()
        .filter_map(|(key, text)| Some((key.to_string(), toml::Value::String(text?.to_string()))))
        .collect();
    chosen.insert("advisor".to_string(), toml::Value::Table(advisor));
    chosen
}

/// Takes `[advisor] level` and `node` from the Dreamference config and returns the node's name.
/// `RAGON_ADVISOR_LEVEL` and `RAGON_ADVISOR_NODE` win over them, for one session; set but blank, they
/// are as good as unset.
fn apply_config(env: &mut ragon_advise::Env, settings: &toml::Table, var: impl Fn(&str) -> Option<String>) -> Option<String> {
    let value = |name: &str, key: &str| {
        var(name).filter(|text| !text.trim().is_empty()).or_else(|| advisor_key(settings, key).map(str::to_string))
    };
    env.level = resolve::parse_level(value("RAGON_ADVISOR_LEVEL", "level").as_deref());
    value("RAGON_ADVISOR_NODE", "node")
}

/// Answers a hook. Codex runs it after every tool call, so the network is searched only when the
/// event asks for a consult.
fn answer_hook(event: ragon_advise::Event, input: &str, env: &ragon_advise::Env, config: Option<&str>, discover: &dyn Fn() -> Discovery) -> Option<String> {
    let ledger = |rollout: &str, cwd: &Path| {
        let status = crate::ledger::git_status(cwd);
        crate::ledger::Ledger::from_rollout(rollout, cwd, status.as_deref()).render()
    };
    let find = |env: &mut ragon_advise::Env| bind_trusted_record(env, &discover(), config);
    ragon_advise::run_hook_finding(event, input, env, &find, &ledger)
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

/// `ragon advise --status`: the resolved advisor node and the level. `config` is the
/// user's `advisor.node`; the level is the one `Env` carries.
///
/// At air-gap `on` it never browses: a browse is multicast DNS, and the desktop app runs this
/// command by itself for its "Advisor" line, so nobody asked for those packets (#864). It then says
/// what this machine remembers. A consult still looks for its paired node.
fn status(env: &ragon_advise::Env, config: Option<&str>, discover: &dyn Fn() -> Discovery) -> String {
    if env.airgap {
        return resolve::status_unsearched(resolve::recall(&env.home).as_deref(), env.level);
    }
    let search = Search::begin(&env.home);
    let found = discover();
    let resolved = resolve_and_remember(&found, env, config, search);
    let suggestion = if resolved.is_none() {
        found.unpaired.iter().find(|advert| advert.advisor && !advert.behind).map(peer)
    } else {
        None
    };
    let text = resolve::status_with(resolved.as_ref(), env.level, suggestion.as_ref());
    let peers: Vec<Peer> = found.paired.iter().map(|record| peer(&record.advert)).collect();
    match config {
        Some(name) if resolved.is_none() && resolve::sharing(&peers, name).len() > 1 => {
            format!("{text}\nseveral paired nodes are called {}, so none of them is asked; give the advisor a name of its own", name.trim())
        }
        _ => text,
    }
}

/// The advisor among the paired nodes, remembered for the next session. Two paired devices can share
/// a name, and such a name leads to neither: it is not remembered, so a consult selects by the
/// advertisement again.
fn resolve_and_remember(found: &Discovery, env: &ragon_advise::Env, config: Option<&str>, search: Search) -> Option<resolve::Resolved> {
    let (selected, source) = resolve_among(found, &env.home, config)?;
    let peers: Vec<Peer> = found.paired.iter().map(|record| peer(&record.advert)).collect();
    let peer = peer(&selected.advert);
    if resolve::named(&peers, &peer.name).is_some() {
        search.remember(&peer.name);
    }
    Some(resolve::Resolved { peer, source })
}

/// The advisor of the session about to start, from what this machine already knows: the user's
/// `advisor.node`, else the node remembered from an earlier search. A start never searches the
/// network and never waits for it; the consult itself finds the node's address. None at
/// `advisor.level` off, and none when no node is paired.
fn session_advisor(env: &ragon_advise::Env, config: Option<&str>, paired: bool) -> Option<resolve::Resolved> {
    if env.level == ragon_advise::Level::Off || !paired {
        return None;
    }
    let known = |name: String, source| resolve::Resolved { peer: Peer { name, url: String::new(), advisor: true }, source };
    match config {
        Some(name) => Some(known(name.trim().to_string(), Source::Config)),
        None => resolve::recall(&env.home).map(|name| known(name, Source::Remembered)),
    }
}

/// Registers the advisor hooks for the session about to start (spec section 2: "the main session's
/// launcher registers the hooks") and exports the node's name as `RAGON_ADVISOR_NODE` to Codex and so
/// to the hooks. Its address is not exported: a consult takes the address, the pin and the paired
/// flag from one record ([`bind_trusted_record`]). With no advisor known, or `advisor.level` off,
/// nothing is registered and the entries of an earlier session are removed (ADV-N2).
pub fn register(codex_home: &Path, interactive: bool, airgap: bool) {
    let mut env = ragon_advise::Env::from_process();
    env.airgap = airgap;
    let settings = settings_now();
    let node = apply_config(&mut env, &settings, |name| std::env::var(name).ok());
    env.set_time_limit(&settings, std::time::Instant::now());
    let paired = crate::auth::pin::any(codex_home);
    let Some(resolved) = register_known(codex_home, &env, node.as_deref(), paired, &search_for_the_next_session) else { return };
    // SAFETY: the launcher starts no thread of its own that reads the environment at this point;
    // `ragon delegate` and the remote default make the same kind of export.
    unsafe { std::env::set_var("RAGON_ADVISOR_NODE", &resolved.peer.name) };
    if interactive {
        crate::notice::say(&format!("advisor: {} ({} consults)", resolved.peer.name, resolve::level_name(env.level)));
    }
}

/// [`register`] without the environment: writes the hooks and returns the advisor they consult. When
/// nodes are paired and none is known to be the advisor, `look` searches for one, for the next session,
/// unless a search is running or one has just found none ([`search::claim`]).
fn register_known(codex_home: &Path, env: &ragon_advise::Env, node: Option<&str>, paired: bool, look: &dyn Fn()) -> Option<resolve::Resolved> {
    let resolved = session_advisor(env, node, paired);
    if resolved.is_none()
        && paired
        && !env.airgap
        && env.level != ragon_advise::Level::Off
        && search::claim(&env.home, crate::auth::pin::newest(codex_home), std::time::SystemTime::now())
    {
        look();
    }
    let hooks = resolve::hook_registration(resolved.as_ref(), env.level, "ragon", env.hook_timeout_secs());
    let config = codex_home.join("config.toml");
    let has_hooks_json = codex_home.join("hooks.json").is_file();
    if let Ok(exe) = std::env::current_exe() {
        let existing = std::fs::read_to_string(&config).unwrap_or_default();
        if let Ok(updated) = with_advisor_hooks(&existing, &config, &exe, &hooks, !has_hooks_json, cfg!(windows))
            && updated != existing
        {
            let _ = crate::write_atomically(&config, updated.as_bytes());
        }
    }
    resolved
}

/// Looks for the advisor beside the session: `ragon advise --status` searches the network once and
/// remembers what it finds. Nobody waits for it, and it ends by itself.
fn search_for_the_next_session() {
    use std::process::{Command, Stdio};
    let Ok(exe) = std::env::current_exe() else { return };
    let mut command = Command::new(exe);
    command.args(["advise", "--status"]).env(BESIDE_A_SESSION, "1");
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(crate::DETACHED_PROCESS_FLAGS);
    }
    let _ = command.spawn();
}

/// `config.toml` text with the advisor's `PostToolUse` and `Stop` groups present as `hooks` says
/// (the entries of `hook_registration`), or absent when `hooks` is empty or `enabled` is false.
pub fn with_advisor_hooks(
    existing: &str,
    config: &Path,
    exe: &Path,
    hooks: &[serde_json::Value],
    enabled: bool,
    windows: bool,
) -> anyhow::Result<String> {
    let mut text = existing.to_string();
    for event in ["PostToolUse", "Stop"] {
        let entry = hooks.iter().find(|h| h["event"] == event).filter(|_| enabled);
        let leak = |s: &str| -> &'static str { Box::leak(s.to_string().into_boxed_str()) };
        // The group is recognised by this launcher's program and `advise --hook <event>`; the matcher is empty.
        let hook = crate::compaction::SessionHook {
            subcommand: leak(&format!("advise --hook {event}")),
            takes_argument: false,
            matcher: "",
            timeout: entry.and_then(|h| h["timeout_sec"].as_i64()).unwrap_or(30),
            event: leak(event),
            status_message: leak(entry.and_then(|h| h["statusMessage"].as_str()).unwrap_or("")),
            context_limit: None,
        };
        let command = crate::compaction::hook_command_on(exe, &hook, "", windows);
        text = crate::compaction::with_session_hook(&text, config, &command, &hook, entry.is_some())?;
    }
    Ok(text)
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
    fn a_shared_name_never_leads_to_the_other_node_whichever_is_listed_first() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        let advisor = || record(home.path(), "device-b", "shared", "two.invalid", true);
        let other = || record(home.path(), "device-a", "shared", "one.invalid", false);

        let first = Discovery { paired: vec![advisor(), other()], unpaired: Vec::new() };
        assert_eq!(resolve_and_remember(&first, &env, None, Search::begin(home.path())).unwrap().peer.name, "shared");
        assert_eq!(resolve::recall(home.path()), None);

        let next = Discovery { paired: vec![other(), advisor()], unpaired: Vec::new() };
        for name in [None, Some("shared")] {
            bind_trusted_record(&mut env, &next, name);
            assert_eq!(env.url.as_deref(), Some("https://two.invalid:9443"), "{name:?}");
        }
    }

    #[test]
    fn a_start_searches_only_beside_the_session_and_only_when_a_node_is_paired() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(&home.path().join("advisor"));
        let searches = std::cell::Cell::new(0);
        let search = || searches.set(searches.get() + 1);
        let config = || std::fs::read_to_string(home.path().join("config.toml")).unwrap_or_default();

        // No paired node: no search and no hook, whatever is named or remembered.
        assert_eq!(register_known(home.path(), &env, Some("advisor-box"), false, &search), None);
        assert_eq!((searches.get(), config()), (0, String::new()));

        // Paired, but no advisor known: this session has none, the next one may.
        assert_eq!(register_known(home.path(), &env, None, true, &search), None);
        assert_eq!((searches.get(), config()), (1, String::new()));
        env.airgap = true;
        assert_eq!(register_known(home.path(), &env, None, true, &search), None);
        env.airgap = false;
        assert_eq!(searches.get(), 1);

        // Known from the last search, or named by the user: hooks, and no search.
        resolve::remember(&env.home, "advisor-box");
        let known = register_known(home.path(), &env, None, true, &search).unwrap();
        assert_eq!((known.peer.name.as_str(), known.source), ("advisor-box", Source::Remembered));
        assert!(config().contains("[[hooks.Stop]]") && config().contains("Advisor on advisor-box"), "{}", config());
        let named = register_known(home.path(), &env, Some("spark-2"), true, &search).unwrap();
        assert_eq!((named.peer.name.as_str(), named.source), ("spark-2", Source::Config));

        // Off: no search, and the hooks go.
        env.level = ragon_advise::Level::Off;
        assert_eq!(register_known(home.path(), &env, None, true, &search), None);
        assert_eq!(searches.get(), 1);
        assert!(!config().contains("[[hooks.") && !config().contains("Advisor on"), "{}", config());
    }

    #[test]
    fn a_pinned_node_counts_as_paired_and_an_empty_folder_does_not() {
        let home = tempfile::tempdir().unwrap();
        assert!(!crate::auth::pin::any(home.path()));
        let pin = crate::auth::pin::path(home.path(), "device-a");
        std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
        assert!(!crate::auth::pin::any(home.path()));
        std::fs::write(pin, "pem").unwrap();
        assert!(crate::auth::pin::any(home.path()));
    }

    #[test]
    fn the_config_sets_level_and_node_and_the_environment_wins() {
        let settings: toml::Table = "advisor.level = \"off\"\nadvisor.node = \"spark-2\"\n".parse().unwrap();
        let mut env = ragon_advise::Env::new(Path::new("/nonexistent"));

        assert_eq!(apply_config(&mut env, &settings, |_| None).as_deref(), Some("spark-2"));
        assert_eq!(env.level, ragon_advise::Level::Off);

        let var = |name: &str| Some(if name == "RAGON_ADVISOR_LEVEL" { "verdict" } else { "spark-3" }.to_string());
        assert_eq!(apply_config(&mut env, &settings, var).as_deref(), Some("spark-3"));
        assert_eq!(env.level, ragon_advise::Level::Verdict);

        assert_eq!(apply_config(&mut env, &toml::Table::new(), |_| None), None);
        assert_eq!(env.level, ragon_advise::Level::Auto);
    }

    #[test]
    fn a_tool_call_searches_the_network_only_when_it_asks_for_a_consult() {
        let home = tempfile::tempdir().unwrap();
        let env = ragon_advise::Env::new(&home.path().join("advisor"));
        let browses = std::cell::Cell::new(0);
        let discover = || {
            browses.set(browses.get() + 1);
            Discovery { paired: Vec::new(), unpaired: Vec::new() }
        };
        let line = |payload: serde_json::Value| serde_json::json!({"type": "response_item", "payload": payload}).to_string();
        let rollout = home.path().join("rollout.jsonl");
        let after = |id: &str, lines: &[String]| {
            std::fs::write(&rollout, lines.join("\n")).unwrap();
            let input = serde_json::json!({"session_id": "s1", "transcript_path": rollout, "cwd": home.path(), "tool_use_id": id}).to_string();
            assert_eq!(answer_hook(ragon_advise::Event::PostToolUse, &input, &env, None, &discover), None);
            browses.get()
        };
        let mut lines = Vec::new();
        for (run, expected) in [(1, 0), (2, 0), (3, 1)] {
            let id = format!("c{run}");
            lines.push(line(serde_json::json!({"type": "function_call", "name": "exec_command", "call_id": id, "arguments": "{\"cmd\":\"pytest\"}"})));
            // At a command's own hook only this record says how it ended.
            let ended = serde_json::json!({"type": "CommandExecution", "id": id, "exit_code": 1, "aggregated_output": "FAILED"});
            lines.push(serde_json::json!({"type": "event_msg", "payload": {"type": "item_completed", "item": ended}}).to_string());
            assert_eq!(after(&id, &lines), expected, "after failure {run}");
            lines.push(line(serde_json::json!({"type": "function_call_output", "call_id": id, "output": "Process exited with code 1\nOutput:\nFAILED"})));
        }
        // A tool that succeeds afterwards is no reason to look again.
        lines.push(line(serde_json::json!({"type": "function_call", "name": "read_page", "call_id": "m0", "arguments": "{\"page\":1}"})));
        assert_eq!(after("m0", &lines), 1);
    }

    #[test]
    fn a_hook_of_the_user_that_also_ends_in_hook_stop_stays_as_it_is() {
        let config = Path::new("/tmp/codex/config.toml");
        let users = "[[hooks.Stop]]\n\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = \"formatter --hook Stop\"\ntimeout = 5\n";
        assert_eq!(with_advisor_hooks(users, config, Path::new("/bin/ragon"), &[], true, false).unwrap(), users);
        let on = with_advisor_hooks(users, config, Path::new("/bin/ragon"), &entries(), true, false).unwrap();
        assert!(on.starts_with(users.trim_end()) && on.contains("/bin/ragon advise --hook Stop"), "{on}");
        // An entry of an earlier install is still ours: replaced, then removed.
        let moved = with_advisor_hooks(&on, config, Path::new("/opt/ragon"), &entries(), true, false).unwrap();
        assert!(!moved.contains("/bin/ragon") && moved.matches("[[hooks.Stop]]").count() == 2, "{moved}");
        let off = with_advisor_hooks(&moved, config, Path::new("/opt/ragon"), &[], true, false).unwrap();
        assert!(off.contains("formatter --hook Stop") && !off.contains("advise --hook"), "{off}");
    }

    /// `formatter advise --hook Stop` and the like are the user's: another program, or more words.
    #[test]
    fn a_command_of_the_user_with_the_advisors_words_stays_as_it_is() {
        let config = Path::new("/tmp/codex/config.toml");
        for command in [
            "formatter advise --hook Stop",
            "formatter advise --hook Stop --check",
            "/bin/ragon advise --hook Stop --check",
            "python3 /bin/ragon advise --hook Stop",
        ] {
            let users = format!("[[hooks.Stop]]\n\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = \"{command}\"\ntimeout = 5\n");
            assert_eq!(with_advisor_hooks(&users, config, Path::new("/bin/ragon"), &[], true, false).unwrap(), users);
            let on = with_advisor_hooks(&users, config, Path::new("/bin/ragon"), &entries(), true, false).unwrap();
            assert!(on.starts_with(users.trim_end()), "{on}");
            let off = with_advisor_hooks(&on, config, Path::new("/bin/ragon"), &[], true, false).unwrap();
            assert_eq!(off.trim_end(), users.trim_end());
        }
    }

    #[test]
    fn the_users_off_holds_with_a_blank_variable_and_in_a_repository_with_its_own_file() {
        let table = |text: &str| text.parse::<toml::Table>().unwrap();
        let level = |settings: &toml::Table, var: Option<&str>| {
            let mut env = ragon_advise::Env::new(Path::new("/nonexistent"));
            apply_config(&mut env, settings, |name| var.filter(|_| name == "RAGON_ADVISOR_LEVEL").map(str::to_string));
            env.level
        };
        use ragon_advise::Level::{Auto, Off, Verdict};
        let off = table("advisor.level = \"off\"\nadvisor.node = \"spark-2\"");
        for (var, expected) in [(None, Off), (Some(""), Off), (Some("  "), Off), (Some("verdict"), Verdict)] {
            assert_eq!(level(&off, var), expected, "{var:?}");
        }
        assert_eq!(level(&table("advisor.level = \"auto\""), Some("OFF")), Off);

        // The repository's file says nothing about the advisor, says it blank, or asks for more.
        for file in ["ragon_compaction_ledger = true", "advisor.level = \" \"", "advisor.level = \"auto\"", "advisor = 1"] {
            let merged = with_user_advisor(table(file), true, &off);
            assert_eq!((level(&merged, None), advisor_key(&merged, "node")), (Off, Some("spark-2")), "{file}");
        }
        let kept = with_user_advisor(table("ragon_compaction_ledger = true"), true, &off);
        assert_eq!(kept["ragon_compaction_ledger"].as_bool(), Some(true));
        // It may ask for less, and set what the user does not.
        assert_eq!(level(&with_user_advisor(table("advisor.level = \"off\""), true, &table("advisor.level = \"auto\"")), None), Off);
        assert_eq!(level(&with_user_advisor(table("advisor.level = \"verdict\""), true, &toml::Table::new()), None), Verdict);
        // A file the user named with DREAMFERENCE_CONFIG_PATH is the user's own word.
        assert_eq!(level(&with_user_advisor(table("advisor.level = \"auto\""), false, &off), None), Auto);
        assert_eq!(level(&with_user_advisor(table("a = 1"), false, &off), None), Off);
    }

    #[test]
    fn a_start_does_not_search_again_until_another_node_is_paired() {
        let home = tempfile::tempdir().unwrap();
        let env = ragon_advise::Env::new(&home.path().join("advisor"));
        let pin = |id: &str| {
            let pin = crate::auth::pin::path(home.path(), id);
            std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
            std::fs::write(pin, "pem").unwrap();
        };
        let searches = std::cell::Cell::new(0);
        let start = || {
            register_known(home.path(), &env, None, true, &|| searches.set(searches.get() + 1));
            searches.get()
        };
        assert_eq!(crate::auth::pin::newest(home.path()), None);
        pin("device-a");
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!((start(), start(), start()), (1, 1, 1));
        std::thread::sleep(std::time::Duration::from_millis(20));
        pin("device-b");
        // While a search runs the start leaves it alone; the new node is looked for at the next one.
        let running = search::hold(&env.home).unwrap();
        assert_eq!(start(), 1);
        drop(running);
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!((start(), start()), (2, 2));
    }

    #[test]
    fn a_name_two_advisors_share_is_refused_and_the_status_says_so() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        for order in [["device-a", "device-b"], ["device-b", "device-a"]] {
            let found = || Discovery {
                paired: order.iter().map(|id| record(home.path(), id, "shared", &format!("{id}.invalid"), true)).collect(),
                unpaired: Vec::new(),
            };
            bind_trusted_record(&mut env, &found(), Some("shared"));
            assert_eq!((env.paired, env.url.as_deref(), env.ca_file.as_deref()), (false, None, None));
            let text = status(&env, Some("shared"), &found);
            assert!(text.starts_with("advisor node: none\n") && text.contains("several paired nodes are called shared"), "{text}");
        }
        assert_eq!(resolve::recall(home.path()), None);
    }

    /// A Stop hook in which the user put a statement of their own around the launcher's call is theirs,
    /// switched on or off; the launcher's own is still replaced, wherever Windows was installed, and removed.
    #[test]
    fn on_windows_a_hook_the_user_added_a_statement_to_stays_as_it_is() {
        let config = Path::new(r"C:\Ragon Home\config.toml");
        let exe = Path::new(r"C:\Apps\ragon.exe");
        let register = |text: &str, on: bool| {
            let entries = if on { entries() } else { Vec::new() };
            with_advisor_hooks(text, config, exe, &entries, true, true).unwrap()
        };
        let commands = |text: &str| -> Vec<String> {
            let parsed: toml::Table = text.parse().unwrap();
            let groups = parsed.get("hooks").and_then(|hooks| hooks.get("Stop")).and_then(toml::Value::as_array).cloned().unwrap_or_default();
            groups.iter().map(|group| group["hooks"][0]["command"].as_str().unwrap().to_string()).collect()
        };
        let genuine = commands(&register("", true)).remove(0);
        let at = genuine.find(r"\System32").unwrap();
        let elsewhere = format!(r"D:\WinNT{}", &genuine[at..]);
        let file = |command: &str| format!("[[hooks.Stop]]\n\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = {}\ntimeout = 5\n", serde_json::json!(command));
        for theirs in [
            format!("Write-Output 'advisor audit'; {genuine}"),
            format!("& {genuine}"),
            format!(r"D:\tools\log.exe & {genuine}"),
            format!(" {genuine}"),
            format!("{genuine}; Write-Output done"),
            format!(r"C:\my tools{}", &genuine[at..]),
            format!(r"tools{}", &genuine[at..]),
            // A plain folder, but not as the launcher writes it.
            format!(r"C:\Windows\{}", &genuine[at..]),
        ] {
            let before = file(&theirs);
            assert_eq!(commands(&register(&before, false)), [theirs.as_str()], "off");
            let on = register(&before, true);
            assert_eq!(commands(&on), [theirs.as_str(), genuine.as_str()], "on");
            assert_eq!(commands(&register(&on, false)), [theirs.as_str()], "off again");
        }
        for ours in [&genuine, &elsewhere] {
            assert_eq!(commands(&register(&file(ours), true)), [genuine.as_str()]);
            assert!(commands(&register(&file(ours), false)).is_empty());
        }
    }

    #[test]
    fn on_windows_the_advisor_hooks_are_encoded_and_replace_the_quoted_ones_in_place() {
        let config = Path::new(r"C:\Ragon Home\config.toml");
        let exe = Path::new(r"C:\Ragon's bin\ragon.exe");
        // What an earlier version wrote: PowerShell refuses a quoted path followed by arguments.
        let old = "[[hooks.Stop]]\n\n[[hooks.Stop.hooks]]\ntype = \"command\"\ncommand = '\"C:\\Ragon\\ragon.exe\" advise --hook Stop'\n";
        let on = with_advisor_hooks(old, config, exe, &entries(), true, true).unwrap();
        let parsed: toml::Table = on.parse().unwrap();
        for event in ["PostToolUse", "Stop"] {
            let groups = parsed["hooks"][event].as_array().unwrap();
            assert_eq!(groups.len(), 1, "{on}");
            let command = groups[0]["hooks"][0]["command"].as_str().unwrap();
            let script = crate::compaction::decode_windows_hook_script(command).unwrap();
            assert_eq!(script, format!(r"$ErrorActionPreference='Stop'; & 'C:\Ragon''s bin\ragon.exe' advise --hook {event}; exit $LASTEXITCODE"));
        }
        assert_eq!(with_advisor_hooks(&on, config, exe, &entries(), true, true).unwrap(), on);
        let off = with_advisor_hooks(&on, config, exe, &[], true, true).unwrap();
        assert!(!off.contains("[[hooks."), "{off}");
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
        let on = with_advisor_hooks("model = \"m\"\n", config, Path::new("/bin/ragon"), &entries(), true, false).unwrap();
        assert!(on.contains("[[hooks.PostToolUse]]") && on.contains("[[hooks.Stop]]"), "{on}");
        assert!(on.contains("/bin/ragon advise --hook PostToolUse") && on.contains("/bin/ragon advise --hook Stop"), "{on}");
        assert!(on.contains("timeout = 1230") && on.contains("Advisor on adv is reviewing"), "{on}");
        assert!(on.contains("trusted_hash"), "Codex skips a hook nobody trusted: {on}");
        // Registered again: unchanged, no second group.
        assert_eq!(with_advisor_hooks(&on, config, Path::new("/bin/ragon"), &entries(), true, false).unwrap(), on);
        // No advisor (ADV-N2), advisor.level off, or hooks.json in use: the entries go.
        for gone in [with_advisor_hooks(&on, config, Path::new("/bin/ragon"), &[], true, false), with_advisor_hooks(&on, config, Path::new("/bin/ragon"), &entries(), false, false)] {
            let gone = gone.unwrap();
            assert!(!gone.contains("advise --hook") && !gone.contains("Advisor on"), "{gone}");
            assert!(gone.contains("model = \"m\""));
        }
        assert_eq!(with_advisor_hooks("model = \"m\"\n", config, Path::new("/bin/ragon"), &[], true, false).unwrap(), "model = \"m\"\n");
    }
}
