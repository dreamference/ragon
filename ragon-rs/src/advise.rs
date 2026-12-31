//! `ragon advise`: the advisor hooks and the by-hand question (specs/DREAMFERENCE_RAGON_ADVISOR_NODE.md
//! section 3). The logic is the `ragon-advise` crate; this file reads stdin and the environment and adds
//! the compaction ledger to the packet.
//!
//! `ragon advise --hook <PostToolUse|Stop|SessionStart|UserPromptSubmit>` is a hook command: JSON on stdin, JSON on stdout, exit 0
//! always, so a failing advisor never shows up in a session. `ragon advise "<question>"` asks once.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::node::Advert;
use door::Door;
use ragon_advise::resolve::{self, Peer, Source};
use ragon_advise::search::Search;

mod door;

pub use door::{meet, meet_known};

/// The key that ends an advisor's wait in the terminal app, with Alt (ruling 76).
const SKIP_KEY: char = 's';

/// Codex's line when several hooks with different messages run at once.
const SEVERAL_HOOKS: &str = "Running hooks";

/// Whether the session runs on another machine: its hooks wait for a file there, not here.
static REMOTE: AtomicBool = AtomicBool::new(false);

thread_local! {
    static SKIP_FILE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

/// Called once at the start with the command line's words: whether one of them is a `--remote`.
pub fn note_remote(words: &[String]) {
    REMOTE.store(has_remote(words), Ordering::Relaxed);
}

fn has_remote(words: &[String]) -> bool {
    words.iter().any(|word| word == "--remote" || word.starts_with("--remote="))
}

/// Makes this thread's skip key write beside `file`, the name of the shared skip file: for tests of the key inside Codex's own test suite
/// (codex-tests/patches), which run on one thread each.
pub fn skip_file_on_this_thread(file: PathBuf) {
    SKIP_FILE.with(|slot| *slot.borrow_mut() = Some(file));
}

/// The line the terminal app shows for a running hook (patch 0067): the advisor's names the skip
/// key, in front, because a narrow window cuts the end. Every other hook's stays as it is.
pub fn waiting_text(message: &str) -> String {
    waiting_line(message, REMOTE.load(Ordering::Relaxed))
}

fn waiting_line(message: &str, remote: bool) -> String {
    if remote || !resolve::is_consult(message) { message.to_string() } else { format!("Alt+S to skip: {message}") }
}

/// Alt and `key` pressed while the terminal app shows `shown` for the running hooks of `thread` (patch
/// 0067). True when it was the skip key and the skip is written. Beside another hook the advisor's own
/// line is not shown; a skip that nobody waits for is ignored by the next consult.
pub fn skip_key<T: std::fmt::Display>(key: char, shown: &str, thread: Option<T>) -> bool {
    let Some(thread) = thread else { return false };
    let here = SKIP_FILE.with(|slot| slot.borrow().clone());
    let file = skip_file_of(&thread.to_string(), here, &|name| std::env::var(name).ok());
    skip_key_to(key, shown, REMOTE.load(Ordering::Relaxed), &file)
}

/// The file that the hook of `thread` waits for: the one the environment names, or else the thread's own.
fn skip_file_of(thread: &str, here: Option<PathBuf>, lookup: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    let named = here.is_none() && lookup("RAGON_ADVISOR_SKIP_FILE").is_some_and(|file| !file.is_empty());
    let file = here.unwrap_or_else(|| ragon_advise::skip_file(lookup));
    if named { file } else { ragon_advise::session_skip_file(&file, thread) }
}

fn skip_key_to(key: char, shown: &str, remote: bool, file: &Path) -> bool {
    let waits = resolve::is_consult(shown) || shown == SEVERAL_HOOKS;
    key.eq_ignore_ascii_case(&SKIP_KEY) && waits && !remote && ragon_advise::press_skip(file).is_ok()
}

const USAGE: &str = "Usage: ragon advise --hook <PostToolUse|Stop|SessionStart|UserPromptSubmit> (a Codex hook: JSON on stdin) | ragon advise --status | ragon advise \"<question>\"";

pub fn run_cli(args: &[String]) -> i32 {
    use ragon_advise::setup;
    let started = std::time::Instant::now();
    let first = args.first().map(String::as_str);
    let hook = first == Some("--hook");
    let recorded = recorded_setup(settings_now);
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
    let settings = settings_now();
    let config = apply_config(&mut env, &settings, |name| std::env::var(name).ok());
    env.set_time_limit(&settings, started);
    env.set_short_context(&settings);
    env.set_effort_rule(&settings);
    env.stream = stream_enabled_in(&settings);
    if recorded_advisor(&env, &recorded).is_none()
        && let Some(door) = Door::handed()
        && let Some(home) = ragon_airgapped::codex_home()
    {
        door.bind_handed(&mut env, &home);
    }
    match first {
        Some("--hook") => {
            let Some(mut event) = args.get(1).and_then(|name| ragon_advise::Event::parse(name)) else {
                eprintln!("{USAGE}");
                return 2;
            };
            if matches!(event, ragon_advise::Event::PostToolUse) && args.get(2).is_some_and(|s| s == "--prompt-submit") {
                event = ragon_advise::Event::UserPromptSubmit;
            }
            let mut input = String::new();
            if std::io::stdin().read_to_string(&mut input).is_err() {
                return 0;
            }
            if let Some(answer) = answer_hook(event, &input, &env, &recorded, config.as_deref(), &discover) {
                println!("{answer}");
            }
            0
        }
        Some("--status") => {
            println!("{}", status(&env, &recorded, config.as_deref(), discover));
            0
        }
        Some(question) if !question.starts_with("--") => {
            bind_record(&mut env, &recorded, config.as_deref(), discover);
            let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
            let answered = ragon_advise::terminal::stdout()
                .map_err(|error| error.to_string())
                .and_then(|out| manual(&env, &args.join(" "), &cwd, out));
            match answered {
                Ok(()) => 0,
                Err(reason) => {
                    // A stderr that nobody reads must not hold up the end of the command.
                    ragon_advise::terminal::Terminal::new(&env, std::io::stderr())
                        .last(&format!("ragon advise: no advice: {reason}\n"));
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

/// The setup recorded on this box. A chain of Macs counts only while `[features] advisor_mac_chain` is
/// on: without it nothing is registered, handed to a session or asked. The settings are read only
/// when a chain is recorded.
fn recorded_setup(settings: impl FnOnce() -> toml::Table) -> ragon_advise::setup::Setup {
    let recorded = ragon_advise::setup::state_dir().map(|dir| ragon_advise::setup::read(&dir)).unwrap_or_default();
    let on = |settings: toml::Table| settings.get("features").and_then(|f| f.get("advisor_mac_chain")).and_then(toml::Value::as_bool) == Some(true);
    if recorded.chain && !on(settings()) { Default::default() } else { recorded }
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
/// event asks for a consult. Without a setup that this session was handed it does nothing at all.
fn answer_hook(
    event: ragon_advise::Event,
    input: &str,
    env: &ragon_advise::Env,
    setup: &ragon_advise::setup::Setup,
    config: Option<&str>,
    discover: &dyn Fn() -> Discovery,
) -> Option<String> {
    if !env.set_up {
        return None;
    }
    let ledger = |rollout: &str, cwd: &Path| {
        let status = crate::ledger::git_status_by(cwd, env.collect_by());
        crate::ledger::Ledger::from_rollout(rollout, cwd, status.as_deref()).render()
    };
    let find = |env: &mut ragon_advise::Env| bind_record(env, setup, config, discover);
    ragon_advise::run_hook_finding(event, input, env, &find, &ledger)
}

fn manual(env: &ragon_advise::Env, question: &str, cwd: &Path, out: impl Write + Send + 'static) -> Result<(), String> {
    let terminal = ragon_advise::terminal::Terminal::new(env, out);
    let mut failed = None;
    let answer = ragon_advise::hook::ask_answer(env, question, cwd, |text| {
        // The loading line is not part of the answer, which follows on stdout.
        if ragon_advise::hook::is_loading_notice(text) {
            eprint!("{text}");
            return Ok(());
        }
        terminal.put(text).inspect_err(|error| failed = Some(error.to_string()))
    });
    let shown = terminal.line_is_open();
    let mut answer = match failed.map_or(answer, Err) {
        Ok(answer) => answer,
        Err(reason) => {
            // The line end never lands on half a text.
            if shown { terminal.last("\n"); }
            return Err(reason);
        }
    };
    if shown { answer.next_step.clear(); }
    let remaining = answer.render();
    let end = match (shown, remaining.is_empty()) {
        (true, true) => "\n".to_string(),
        (true, false) => format!("\n{remaining}\n"),
        (false, _) => format!("{remaining}\n"),
    };
    terminal.put(&end).map_err(|error| error.to_string())
}

pub fn session_stream_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(stream_enabled)
}

fn stream_enabled() -> bool {
    stream_enabled_in(&crate::compaction::dreamference_settings())
}

/// The switch as a command started in `cwd` reads it.
fn stream_enabled_at(cwd: &Path) -> bool {
    crate::config_file_at(cwd)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| text.parse::<toml::Table>().ok())
        .is_some_and(|settings| stream_enabled_in(&settings))
}

fn stream_enabled_in(settings: &toml::Table) -> bool {
    settings.get("features")
        .and_then(|features| features.get("advisor_stream")).and_then(toml::Value::as_bool) == Some(true)
}

/// The hook protocol reserves stdout for its final JSON. While the hook runs, the
/// terminal reads the in-progress advice belonging to its own session.
pub fn hook_preview<T: std::fmt::Display>(thread: Option<T>) -> Option<String> {
    let session = thread?.to_string();
    advisor_store().current_preview(&session)
}

fn advisor_store() -> ragon_advise::store::Store {
    let home = ragon_advise::hook::advisor_home(&|key| std::env::var(key).ok().filter(|v| !v.is_empty()));
    ragon_advise::store::Store::new(&home)
}

/// The app-server listener owns one preview for its subscribed thread. A terminal
/// turn event clears it even when the interrupted hook never sends a completion.
pub struct HookPreview {
    turn: String,
    run: String,
    previous: String,
}

impl HookPreview {
    pub fn next(&mut self, thread: impl std::fmt::Display) -> Option<(String, String, String)> {
        self.next_from(&advisor_store(), &thread.to_string())
    }

    fn next_from(
        &mut self,
        store: &ragon_advise::store::Store,
        thread: &str,
    ) -> Option<(String, String, String)> {
        let text = store.current_preview(thread)?;
        if text.trim().is_empty() || self.previous == text {
            return None;
        }
        self.previous.clone_from(&text);
        Some((self.turn.clone(), self.run.clone(), text))
    }
}

pub fn track_hook_preview(
    preview: &mut Option<HookPreview>,
    event: &codex_protocol::protocol::EventMsg,
    cwd: &Path,
) {
    use codex_protocol::protocol::EventMsg;

    match event {
        EventMsg::HookStarted(event)
            if event.run.status_message.as_deref().is_some_and(|text| text.starts_with("Advisor on ")) =>
        {
            *preview = event.turn_id.as_ref()
                .filter(|_| stream_enabled_at(cwd))
                .map(|turn| HookPreview {
                    turn: turn.clone(),
                    run: event.run.id.clone(),
                    previous: String::new(),
                });
        }
        EventMsg::HookCompleted(event) if preview.as_ref().is_some_and(|active| active.run == event.run.id) => {
            *preview = None;
        }
        EventMsg::TurnComplete(_) | EventMsg::TurnAborted(_) => *preview = None,
        _ => {}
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
        // The advert is at the model port: the machine's own authority where the pin is the cluster's.
        Some(crate::auth::pin::of_machine(home, id)).filter(|path| !id.trim().is_empty() && path.is_file())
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
    if env.door {
        return; // `Door::bind` took them from the pin of the cluster's primary
    }
    env.paired = false;
    env.ca_file = None;
    env.node = None;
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
    env.node = Some(selected.advert.node.node.clone());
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
/// `config` is the user's `advisor.node`; the level is the one `Env` carries.
///
/// The Advisor set up on this box comes first; it needs no look at the network. At air-gap `on` it
/// never browses: a browse is multicast DNS, and the desktop app runs this command by itself for its
/// "Advisor" line, so nobody asked for those packets (#864). It then names the recorded address, or
/// else what this machine remembers. A consult still looks for its paired node.
///
/// It says that a session asks a node only when [`session_advisor`] registers the hooks and, after a
/// look at the network, that node is the recorded one: any other gets no question from the hooks.
pub fn status(env: &ragon_advise::Env, setup: &ragon_advise::setup::Setup, config: Option<&str>, discover: impl FnOnce() -> Discovery) -> String {
    if env.door {
        return resolve::status(Some(&door::advisor(env)), env.level);
    }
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
    let search = Search::begin(&env.home);
    let found = discover();
    let asked = recorded.is_some() && bound_peer(&found, setup, &env.home, config).is_some();
    let resolved = resolve_and_remember(&found, env, config, search);
    if asked {
        return resolve::status(resolved.as_ref(), env.level);
    }
    let suggestion = if resolved.is_none() {
        found.unpaired.iter().find(|advert| advert.advisor && !advert.behind).map(peer)
    } else {
        None
    };
    // A node that resolves is only available: a hook asks the one this box's own setup recorded.
    let text = resolve::status_not_asked(resolved.as_ref(), env.level, suggestion.as_ref(), env.set_up);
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

/// The advisor of the session about to start. The recorded setup decides, as it does in the hook
/// itself: without one that this session was handed, or at `advisor.level` off, there is none, also
/// when a paired node advertises an advisor, because its hooks would only answer that the advisor is
/// not set up. A start never searches the network and never waits for it: a consult looks for another
/// box's node when it is due, and asks it only with the recorded address and pin ([`bind_record`]).
fn session_advisor(env: &ragon_advise::Env, setup: &ragon_advise::setup::Setup) -> Option<resolve::Resolved> {
    if env.level == ragon_advise::Level::Off {
        return None;
    }
    recorded_advisor(env, setup).or_else(|| env.door.then(|| door::advisor(env)))
}

/// Registers the advisor hooks for the session about to start (spec section 2: "the main session's
/// launcher registers the hooks") when the setup recorded on this box has an advisor to ask, or when the
/// cluster has one ([`meet`]). A consult
/// takes the address, the pin and the paired flag from one record ([`bind_record`]). With neither,
/// or `advisor.level` off, nothing is registered and the entries of an earlier session are
/// removed (ADV-N2).
pub fn register(codex_home: &Path, interactive: bool) {
    let recorded = recorded_setup(settings_now);
    let mut env = ragon_advise::Env::from_vars(Some(recorded.clone()), &|name| std::env::var(name).ok());
    let settings = settings_now();
    apply_config(&mut env, &settings, |name| std::env::var(name).ok());
    env.set_time_limit(&settings, std::time::Instant::now());
    if let Some(door) = Door::handed() {
        door.bind(&mut env, Some(codex_home), None);
    }
    let resolved = session_advisor(&env, &recorded);
    let hooks = resolve::hook_registration(resolved.as_ref(), env.level, "ragon", env.hook_timeout_secs());
    let config = codex_home.join("config.toml");
    let has_hooks_json = codex_home.join("hooks.json").is_file();
    let install = || -> anyhow::Result<()> {
        let exe = std::env::current_exe()?;
        let kept = ragon_skills::kept::Kept::find(&config)
            .map_err(|error| anyhow::anyhow!("could not read {}: {error}", config.display()))?;
        let existing = kept
            .read_for_update()
            .map_err(|error| anyhow::anyhow!("could not read {}: {error}", config.display()))?;
        let updated = with_advisor_hooks(&existing, &config, &exe, &hooks, !has_hooks_json, cfg!(windows))?;
        if updated != existing {
            kept.write(updated.as_bytes())?;
        }
        Ok(())
    };
    let installed = install();
    if let Some(resolved) = resolved.filter(|_| interactive) {
        let name = &resolved.peer.name;
        let message = if has_hooks_json {
            format!("advisor: {name} (consults skipped while hooks.json is present; use hooks in config.toml)")
        } else if let Err(error) = installed {
            format!("advisor: {name} (could not register consult hooks: {error})")
        } else {
            format!("advisor: {name} ({} consults)", resolve::level_name(env.level))
        };
        crate::notice::say(&message);
    }
}

/// `config.toml` text with the advisor's `PostToolUse`, `Stop`, `SessionStart` and `UserPromptSubmit` groups present as `hooks` says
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
    for (event, matcher) in [("PostToolUse", ""), ("Stop", ""), ("SessionStart", resolve::START_MATCHER), ("UserPromptSubmit", "")] {
        let entry = hooks.iter().find(|h| h["event"] == event).filter(|_| enabled);
        let leak = |s: &str| -> &'static str { Box::leak(s.to_string().into_boxed_str()) };
        // The group is recognised by this launcher's program and `advise --hook <event>` under its matcher.
        let hook = crate::compaction::SessionHook {
            subcommand: leak(&format!("advise --hook {event}")),
            takes_argument: false,
            matcher,
            timeout: entry.and_then(|h| h["timeout_sec"].as_i64()).unwrap_or(30),
            event: leak(event),
            status_message: leak(entry.and_then(|h| h["statusMessage"].as_str()).unwrap_or("")),
            context_limit: None,
        };
        let hook = if event == "UserPromptSubmit" {
            // Remove earlier prompt commands and their trust entries before replacing them.
            for subcommand in [hook.subcommand, "advise --hook SessionStart --prompt-submit"] {
                let previous = crate::compaction::SessionHook { subcommand, ..hook };
                let old = crate::compaction::hook_command_on(exe, &previous, "", windows);
                text = crate::compaction::with_session_hook(&text, config, &old, &previous, false)?;
            }
            crate::compaction::SessionHook { subcommand: resolve::PROMPT_COMMAND, ..hook }
        } else {
            hook
        };
        let command = crate::compaction::hook_command_on(exe, &hook, "", windows);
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
    let recorded = recorded_setup(settings_now);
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
    use std::time::{Duration, Instant};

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
            chain: false,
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
        // The client holds the certificate to that node's id (tracker #2534).
        assert_eq!(env.node.as_deref(), Some("device-b"));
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
    fn a_shared_name_never_leads_to_the_other_node_whichever_is_listed_first() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        let advisor = || record(home.path(), "device-b", "shared", "two.invalid", true);
        let other = || record(home.path(), "device-a", "shared", "one.invalid", false);

        let first = Discovery { paired: vec![advisor(), other()], unpaired: Vec::new() };
        assert_eq!(resolve_and_remember(&first, &env, None, Search::begin(home.path())).unwrap().peer.name, "shared");
        assert_eq!(resolve::recall(home.path()), None);

        let setup = paired_setup(home.path(), "https://two.invalid:9443", "device-b");
        for name in [None, Some("shared")] {
            env.set_up = true;
            bind_record(&mut env, &setup, name, || Discovery { paired: vec![other(), advisor()], unpaired: Vec::new() });
            assert_eq!(env.url.as_deref(), Some("https://two.invalid:9443"), "{name:?}");
        }
    }

    #[test]
    fn a_session_with_a_paired_setup_gets_the_recorded_advisor_without_a_look_at_the_network() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        let setup = paired_setup(home.path(), "https://one.invalid:9443", "device-a");
        for airgap in [false, true] {
            env.airgap = airgap;
            let resolved = session_advisor(&env, &setup).unwrap();
            assert_eq!((resolved.peer.name.as_str(), resolved.source), ("one.invalid", Source::Setup));
        }
        env.level = ragon_advise::Level::Off;
        assert_eq!(session_advisor(&env, &setup), None);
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

    /// An advisor node on 127.0.0.1 that answers the probe and never a completion. Returns its port,
    /// its certificate and the request lines it read.
    fn slow_advisor() -> (u16, String, std::sync::mpsc::Receiver<String>) {
        let signed = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
        let key = rustls::pki_types::PrivateKeyDer::try_from(signed.signing_key.serialize_der()).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![signed.cert.der().clone()], key)
            .unwrap();
        let config = std::sync::Arc::new(config);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (seen, requests) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (config, seen) = (config.clone(), seen.clone());
                std::thread::spawn(move || {
                    let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), stream);
                    let mut raw = Vec::new();
                    let mut buffer = [0; 4096];
                    while !raw.windows(4).any(|part| part == b"\r\n\r\n") {
                        match tls.read(&mut buffer) {
                            Ok(read) if read > 0 => raw.extend_from_slice(&buffer[..read]),
                            _ => return,
                        }
                    }
                    let line = String::from_utf8_lossy(&raw).lines().next().unwrap_or_default().to_string();
                    let probe = line.starts_with("GET /v1/models");
                    let _ = seen.send(line);
                    if probe {
                        let body = r#"{"data":[{"id":"advisor-model","state":"ready"}]}"#;
                        let _ = write!(tls, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        let _ = tls.flush();
                        tls.conn.send_close_notify();
                        let _ = tls.flush();
                    } else {
                        // Until the hook gives up and closes the connection.
                        while matches!(tls.read(&mut buffer), Ok(read) if read > 0) {}
                    }
                });
            }
        });
        (port, signed.cert.pem(), requests)
    }

    #[test]
    fn the_time_spent_finding_the_node_counts_against_the_advisor_time_limit() {
        const LIMIT: Duration = Duration::from_secs(14);
        const DISCOVERY: Duration = Duration::from_secs(10);
        let home = tempfile::tempdir().unwrap();
        let (port, certificate, requests) = slow_advisor();
        std::fs::write(home.path().join("device-a.pem"), certificate).unwrap();
        let setup = paired_setup(home.path(), &format!("https://127.0.0.1:{port}"), "device-a");
        let mut env = ragon_advise::Env::new(&home.path().join("advisor"));
        env.set_up = true;
        env.wait = LIMIT;
        let discover = || {
            std::thread::sleep(DISCOVERY);
            let mut advisor = record(home.path(), "device-a", "advisor-box", "127.0.0.1", true);
            advisor.advert.node.model_port = port;
            Discovery { paired: vec![advisor], unpaired: Vec::new() }
        };
        let line = |payload: serde_json::Value| serde_json::json!({"type": "response_item", "payload": payload}).to_string();
        let lines: Vec<String> = ["c1", "c2", "c3"]
            .iter()
            .flat_map(|id| {
                [
                    line(serde_json::json!({"type": "function_call", "name": "exec_command", "call_id": id, "arguments": "{\"cmd\":\"pytest\"}"})),
                    line(serde_json::json!({"type": "function_call_output", "call_id": id, "output": "Process exited with code 1\nOutput:\nFAILED"})),
                ]
            })
            .collect();
        let rollout = home.path().join("rollout.jsonl");
        std::fs::write(&rollout, lines.join("\n")).unwrap();
        let input = serde_json::json!({"session_id": "s1", "transcript_path": rollout, "cwd": home.path(), "tool_use_id": "c3"}).to_string();

        let started = Instant::now();
        env.set_time_limit(&"[features]\nadvisor_time_limit = true".parse().unwrap(), started);
        let answer = answer_hook(ragon_advise::Event::PostToolUse, &input, &env, &setup, None, &discover);
        let took = started.elapsed();

        // A limit that began again after the search would end at DISCOVERY + LIMIT.
        assert!(took >= LIMIT && took < LIMIT + DISCOVERY - Duration::from_secs(3), "{took:?}");
        let answer: serde_json::Value = serde_json::from_str(&answer.expect("one notice")).unwrap();
        assert_eq!(answer, serde_json::json!({"systemMessage": "The advisor did not answer. Continuing without advice."}));
        // The slow advisor was reached: the probe, then the one question.
        let asked: Vec<String> = requests.try_iter().collect();
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert!(asked[1].starts_with("POST /v1/chat/completions"), "{asked:?}");
    }

    /// Tracker #1182: the diff and the ledger are collected before the question, within its limit.
    #[cfg(target_os = "linux")]
    fn git_takes_long_over_the_checkout(settings: &str) {
        const LIMIT: Duration = Duration::from_secs(8);
        const STUCK: Duration = Duration::from_secs(30);
        let home = tempfile::tempdir().unwrap();
        let (port, certificate, _requests) = slow_advisor();
        std::fs::write(home.path().join("device-a.pem"), certificate).unwrap();
        let setup = paired_setup(home.path(), &format!("https://127.0.0.1:{port}"), "device-a");
        let mut env = ragon_advise::Env::new(&home.path().join("advisor"));
        env.set_up = true;
        env.wait = LIMIT;
        let discover = || {
            let mut advisor = record(home.path(), "device-a", "advisor-box", "127.0.0.1", true);
            advisor.advert.node.model_port = port;
            Discovery { paired: vec![advisor], unpaired: Vec::new() }
        };
        let line = |payload: serde_json::Value| serde_json::json!({"type": "response_item", "payload": payload}).to_string();
        let lines: Vec<String> = ["c1", "c2", "c3"]
            .iter()
            .flat_map(|id| {
                [
                    line(serde_json::json!({"type": "function_call", "name": "exec_command", "call_id": id, "arguments": "{\"cmd\":\"pytest\"}"})),
                    line(serde_json::json!({"type": "function_call_output", "call_id": id, "output": "Process exited with code 1\nOutput:\nFAILED"})),
                ]
            })
            .collect();
        let rollout = home.path().join("rollout.jsonl");
        std::fs::write(&rollout, lines.join("\n")).unwrap();
        let checkout = home.path().join("checkout");
        std::fs::create_dir(&checkout).unwrap();
        let run = |program: &str, args: &[&str]| assert!(std::process::Command::new(program).args(args).current_dir(&checkout).status().unwrap().success());
        run("git", &["init", "--quiet"]);
        std::fs::write(checkout.join("tracked.txt"), "one\n").unwrap();
        run("git", &["add", "tracked.txt"]);
        std::fs::write(checkout.join("tracked.txt"), "two\n").unwrap();
        // A pipe that nothing writes to: git stops where it opens it, the diff at one and the status at the other.
        let pipes = ["attributes", "exclude"].map(|name| checkout.join(".git/info").join(name));
        for pipe in &pipes {
            let _ = std::fs::remove_file(pipe);
            run("mkfifo", &[pipe.to_str().unwrap()]);
        }
        // Lets a git that nobody ends go on, so that the test fails instead of hanging.
        for pipe in pipes {
            std::thread::spawn(move || {
                std::thread::sleep(STUCK);
                // git may open it more than once.
                while pipe.exists() {
                    let _ = std::fs::OpenOptions::new().write(true).open(&pipe);
                }
            });
        }
        let input = serde_json::json!({"session_id": "s1", "transcript_path": rollout, "cwd": checkout, "tool_use_id": "c3"}).to_string();

        let started = Instant::now();
        env.set_time_limit(&settings.parse().unwrap(), started);
        let answer = answer_hook(ragon_advise::Event::PostToolUse, &input, &env, &setup, None, &discover);
        let took = started.elapsed();

        assert!(took >= LIMIT && took < LIMIT + Duration::from_secs(6), "{took:?}");
        let answer: serde_json::Value = serde_json::from_str(&answer.expect("one notice")).unwrap();
        assert_eq!(answer, serde_json::json!({"systemMessage": "The advisor did not answer. Continuing without advice."}));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_checkout_that_git_takes_long_over_counts_against_the_advisor_time_limit() {
        git_takes_long_over_the_checkout("[features]\nadvisor_time_limit = true");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_checkout_that_git_takes_long_over_ends_the_hook_with_a_notice_without_the_time_limit() {
        git_takes_long_over_the_checkout("");
    }

    #[test]
    fn a_tool_call_searches_the_network_only_when_it_asks_for_a_consult() {
        let home = tempfile::tempdir().unwrap();
        let env = ragon_advise::Env::new(&home.path().join("advisor"));
        let setup = paired_setup(home.path(), "https://one.invalid:9443", "device-a");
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
            assert_eq!(answer_hook(ragon_advise::Event::PostToolUse, &input, &env, &setup, None, &discover), None);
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
    fn the_status_promises_a_consult_only_where_a_session_registers_its_hooks_and_asks() {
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
            for (index, setup) in setups.iter().enumerate() {
                resolve::remember(home.path(), "advisor-box");
                // The hooks ask nobody when the node that resolves is not the recorded one.
                let mut consult = env.clone();
                bind_record(&mut consult, setup, None, found);
                if index == 1 || index == 2 {
                    // Another address, or the pin of another device, than the setup recorded.
                    assert_eq!((consult.paired, consult.url.as_deref()), (false, None), "{setup:?}");
                }
                let asks = session_advisor(&env, setup).filter(|_| airgap || consult.url.is_some());
                let text = status(&env, setup, None, found);
                assert_eq!(text.contains("a session consults it"), asks.is_some(), "{setup:?} airgap {airgap}: {text}");
                assert_eq!(text.contains("a session does not consult it"), asks.is_none(), "{text}");
                assert_eq!(text.contains("not searched"), airgap, "{text}");
                let name = asks.filter(|_| airgap).map_or("advisor-box".to_string(), |resolved| resolved.peer.name);
                assert!(text.starts_with(&format!("advisor node: {name} (")), "{text}");
            }
        }
    }

    #[test]
    fn a_session_with_the_advisor_of_this_box_asks_it() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        let setup = ragon_advise::setup::Setup { installed: true, url: "http://127.0.0.1:8730".into(), ca_file: String::new(), pair: Some("pair-1".into()), chain: false };
        for airgap in [false, true] {
            env.airgap = airgap;
            let resolved = session_advisor(&env, &setup).unwrap();
            assert_eq!((resolved.peer.name.as_str(), resolved.source), ("this box", Source::Setup));
        }
    }

    #[test]
    fn a_node_that_only_advertises_an_advisor_gives_a_session_none() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        resolve::remember(home.path(), "advisor-box");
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
                assert_eq!(session_advisor(&env, setup), None, "{setup:?} airgap {airgap}");
            }
        }
        // The session was started under another setup than the recorded one.
        env.set_up = false;
        assert_eq!(session_advisor(&env, &bound), None);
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
    fn a_name_two_advisors_share_is_refused_and_the_status_says_so() {
        let home = tempfile::tempdir().unwrap();
        let mut env = ragon_advise::Env::new(home.path());
        for order in [["device-a", "device-b"], ["device-b", "device-a"]] {
            let found = || Discovery {
                paired: order.iter().map(|id| record(home.path(), id, "shared", &format!("{id}.invalid"), true)).collect(),
                unpaired: Vec::new(),
            };
            // Not even the one the setup recorded: the name says which node, and it names two.
            let setup = paired_setup(home.path(), "https://device-a.invalid:9443", "device-a");
            env.set_up = true;
            bind_record(&mut env, &setup, Some("shared"), found);
            assert_eq!((env.paired, env.url.as_deref(), env.ca_file.as_deref()), (false, None, None));
            let text = status(&env, &setup, Some("shared"), found);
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
        for event in ["PostToolUse", "Stop", "SessionStart", "UserPromptSubmit"] {
            let groups = parsed["hooks"][event].as_array().unwrap();
            assert_eq!(groups.len(), 1, "{on}");
            let command = groups[0]["hooks"][0]["command"].as_str().unwrap();
            let script = crate::compaction::decode_windows_hook_script(command).unwrap();
            let event = if event == "UserPromptSubmit" { "PostToolUse --prompt-submit" } else { event };
            assert_eq!(script, format!(r"$ErrorActionPreference='Stop'; & 'C:\Ragon''s bin\ragon.exe' advise --hook {event}; exit $LASTEXITCODE"));
        }
        assert_eq!(with_advisor_hooks(&on, config, exe, &entries(), true, true).unwrap(), on);
        let off = with_advisor_hooks(&on, config, exe, &[], true, true).unwrap();
        assert!(!off.contains("[[hooks."), "{off}");
    }

    #[test]
    fn prompt_hook_survives_a_launcher_rollback() {
        let config = Path::new("/tmp/config.toml");
        let text = with_advisor_hooks("", config, Path::new("/bin/ragon"), &entries(), true, false).unwrap();
        let parsed: toml::Table = text.parse().unwrap();
        let command = parsed["hooks"]["UserPromptSubmit"][0]["hooks"][0]["command"].as_str().unwrap();
        // Both releases use this Event::parse and the same --hook error branch.
        // Keep the historical parser independent of the launcher's current event set.
        use ragon_advise::Event;
        fn parse(name: &str) -> Option<Event> {
            match name.to_lowercase().replace(['-', '_'], "").as_str() {
                "posttooluse" => Some(Event::PostToolUse),
                "stop" => Some(Event::Stop),
                _ => None,
            }
        }
        let args: Vec<_> = command.split_ascii_whitespace().collect();
        assert_eq!(args.get(..3), Some(["/bin/ragon", "advise", "--hook"].as_slice()));
        let event = args.get(3).and_then(|name| parse(name));
        let home = tempfile::tempdir().unwrap();
        let env = ragon_advise::Env::new(home.path());
        for (release, rejected_exit) in [("v0.9.11.1", 2), ("next/0.9.12@845aeb0bb8", 2)] {
            let (code, stdout, stderr) = match event {
                Some(event) => {
                    let answer = ragon_advise::run_hook(event, r#"{"prompt":"hello"}"#, &env, &|_, _| unreachable!());
                    (0, answer.unwrap_or_default(), "")
                }
                None => (rejected_exit, String::new(), "Usage: ragon advise"),
            };
            assert_eq!((code, stdout.as_str(), stderr), (0, "", ""), "{release}: {command}");
        }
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
    fn advisor_notice_reports_skipped_registration() {
        const CHILD_HOME: &str = "RAGON_TEST_ADVISOR_NOTICE_HOME";
        if let Some(home) = std::env::var_os(CHILD_HOME) {
            register(Path::new(&home), true);
            return;
        }

        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        let url = "http://127.0.0.1:1";
        let peer = "test-advisor";
        let key = b"fixture key";
        let peers = b"ssh-ed25519 fixture";
        let pair = ragon_advise::setup::binding_digest(peer, url, "", b"", key, peers);
        std::fs::write(home.join("link.key"), key).unwrap();
        std::fs::write(home.join("link.peers"), peers).unwrap();
        std::fs::write(home.join("link.bind"), &pair).unwrap();
        let state = serde_json::json!({"installed": true, "peer": peer, "url": url});
        std::fs::write(home.join("state.json"), state.to_string()).unwrap();

        // Keep the test harness's isolation marker when re-running this case.
        let start = || {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "advise::tests::advisor_notice_reports_skipped_registration", "--include-ignored", "--nocapture"])
                .current_dir(home)
                .env("HOME", home)
                .env("USERPROFILE", home)
                .env(CHILD_HOME, home)
                .env("RAGON_ADVISOR_STATE_DIR", home)
                .env("RAGON_ADVISOR_URL", url)
                .env("RAGON_ADVISOR_PAIR", &pair)
                .env("RAGON_ADVISOR_LEVEL", "auto")
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            String::from_utf8(output.stderr).unwrap()
        };
        let notice = start();
        assert!(notice.contains("(auto consults)"), "{notice}");
        let config = home.join("config.toml");
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(text.contains("[[hooks.PostToolUse]]") && text.contains("[[hooks.Stop]]"), "{text}");

        std::fs::write(home.join("hooks.json"), "{}").unwrap();
        let notice = start();
        let text = std::fs::read_to_string(config).unwrap();
        assert!(!text.contains("[[hooks.PostToolUse]]") && !text.contains("[[hooks.Stop]]"), "{text}");
        assert!(notice.contains("hooks.json") && !notice.contains("(auto consults)"), "{notice}");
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

    /// Package #4916: Codex runs it as a session begins, beside the ledger's, which runs after a compaction.
    #[test]
    fn the_start_of_a_session_has_its_own_advisor_hook_beside_the_ledgers() {
        let config = Path::new("/tmp/codex/config.toml");
        let exe = Path::new("/bin/ragon");
        let ledger = crate::compaction::LEDGER_HOOK;
        let command = crate::compaction::hook_command_on(exe, &ledger, "", false);
        let before = crate::compaction::with_session_hook("model = \"m\"\n", config, &command, &ledger, true).unwrap();
        let on = with_advisor_hooks(&before, config, exe, &entries(), true, false).unwrap();
        let parsed: toml::Table = on.parse().unwrap();
        let groups = parsed["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!(groups.len(), 2, "{on}");
        assert_eq!(groups[0]["matcher"].as_str(), Some("compact"));
        assert_eq!(groups[1]["matcher"].as_str(), Some("startup|clear"));
        let hook = &groups[1]["hooks"][0];
        assert_eq!(hook["command"].as_str(), Some("/bin/ragon advise --hook SessionStart"));
        assert_eq!(hook["timeout"].as_integer(), Some(10));
        assert!(hook.get("statusMessage").is_none(), "{on}");
        assert!(on.contains("user_prompt_submit:0:0"), "{on}");
        assert_eq!(on.matches("trusted_hash").count(), 5, "{on}");
        assert_eq!(with_advisor_hooks(&on, config, exe, &entries(), true, false).unwrap(), on);
        assert_eq!(with_advisor_hooks(&on, config, exe, &[], true, false).unwrap().trim_end(), before.trim_end());
    }

    #[test]
    fn the_skip_key_writes_the_file_only_while_an_advisor_may_be_waiting_here() {
        let home = tempfile::tempdir().unwrap();
        let file = home.path().join("advisor").join("skip");
        let consult = waiting_line(&resolve::status_message("adv", 3), false);
        assert_eq!(consult, "Alt+S to skip: Advisor on adv is reviewing (up to 3 min)");
        assert_eq!(waiting_line("checking command policy", false), "checking command policy");
        for (key, shown, remote) in [('x', consult.as_str(), false), ('s', "checking command policy", false), ('s', consult.as_str(), true)] {
            assert!(!skip_key_to(key, shown, remote, &file), "{key} {shown} {remote}");
            assert!(!file.exists(), "{key} {shown} {remote}");
        }
        // On another machine the key does nothing, so the line does not name it.
        for (line, remote) in [("resume --remote wss://box:1", true), ("--remote=wss://box:1", true), ("--remote-auth-token-env X", false), ("", false)] {
            let words: Vec<String> = line.split_whitespace().map(str::to_string).collect();
            assert_eq!(has_remote(&words), remote, "{line}");
        }
        assert_eq!(waiting_line(&resolve::status_message("adv", 3), true), "Advisor on adv is reviewing (up to 3 min)");
        for (key, shown) in [('s', consult.as_str()), ('S', consult.as_str()), ('s', SEVERAL_HOOKS)] {
            assert!(skip_key_to(key, shown, false, &file), "{key} {shown}");
            std::fs::remove_file(&file).expect("the skip file is there");
        }
        // Bug #4751: each thread has its own file, unless the environment names one.
        let codex = |name: &str| (name == "CODEX_HOME").then(|| "/c".to_string());
        assert_eq!(skip_file_of("one", None, &codex), Path::new("/c/advisor/skip-one"));
        assert_eq!(skip_file_of("two", None, &codex), Path::new("/c/advisor/skip-two"));
        assert_eq!(skip_file_of("one", None, &|name| (name == "RAGON_ADVISOR_SKIP_FILE").then(|| "/s".to_string())), Path::new("/s"));
    }

    /// #6204: the advisor's registration at the start of a session writes through a linked `config.toml`. The
    /// target holds hooks of an earlier session, so this start has something to write on any machine.
    #[cfg(unix)]
    #[test]
    fn an_advisor_registration_keeps_a_linked_config() {
        let dir = std::env::temp_dir().join(format!("ragon-advise-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let (target, link) = (dir.join("mine.toml"), dir.join("config.toml"));
        // This program's own hooks, under a status line no setup writes: the registration removes or rewrites them.
        let exe = std::env::current_exe().expect("exe");
        let before = with_advisor_hooks("model = \"m\"\n", &link, &exe, &entries(), true, false).expect("hooks");
        std::fs::write(&target, &before).expect("target");
        std::os::unix::fs::symlink(&target, &link).expect("link");
        register(&dir, false);
        assert_ne!(std::fs::read_to_string(&link).expect("read"), before, "nothing was written");
        assert!(std::fs::symlink_metadata(&link).expect("link").file_type().is_symlink(), "the link was replaced");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod stream_tests;
