//! Skills from OpenAI, Claude, Gemini, OpenClaw and Hermes (specs/DREAMFERENCE_RAGON_SKILLS.md).
//!
//! All five ecosystems use the same `SKILL.md`; what differs is where each keeps skills on disk,
//! what its extra frontmatter means, which tool names the bodies assume, and how skills are
//! installed. This crate is the part of `ragon` that deals with those four things on disk:
//!
//! - [`catalog`]: every skill `ragon` can see and whether the model is offered it;
//! - [`links`]: the `from-<agent>` folders through which another agent's skills are seen;
//! - [`config_entries`]: the `[[skills.config]]` entries that switch a skill off in Codex;
//! - [`install`]: `add`, `remove`, `adopt`, and the record of where a skill came from;
//! - [`glossary`]: the prompt block that maps other agents' tool names onto `ragon`'s.
//!
//! [`start`] is what the launcher runs before every session; [`Request`] is `ragon skill …`.
//! Downloads, the air-gap check and the hook into `ragon`'s start live in the launcher
//! (`ragon-rs/src/skills.rs`), so this crate needs neither the network nor Codex.

use std::io;
use std::path::Path;

pub mod budget;
pub mod builtin;
pub mod catalog;
pub mod config_entries;
pub mod frontmatter;
pub mod glossary;
pub mod install;
pub mod kept;
pub mod links;
pub mod preflight;
pub mod report;
pub mod settings;

#[cfg(test)]
pub(crate) mod testing;

use budget::grouped;
use catalog::Machine;
use catalog::Origin;
use catalog::Plan;
use catalog::Status;
use install::Provenance;
use settings::Settings;

pub const USAGE: &str = "\
Usage: ragon skill <command>

  list [--all]              what the model is offered, by source, and what it is not and why
  show <name>               one skill: what the model sees of it, its origin, licence and files
  add <source> [--yes]      install into ~/.ragon/skills/<name>
                            <source>: openai/<name>, anthropic/<name>, hermes/<category>/<name>,
                            clawhub/<owner>/<slug>, <owner>/<repo>/<path>,
                            https://github.com/<owner>/<repo>/tree/<ref>/<path>, or a folder.
                            A ClawHub skill its scan does not call clean needs a confirmation
                            at a terminal; one it calls malicious is never installed
  remove <name>             delete a skill ragon installed
  search <words>            search the public skill catalogues and ClawHub
  enable <name|path>        offer an unavailable or manual-only skill; use its path if shadowed
  disable <name>            never offer a skill
  source <agent> on|off     link, or stop linking, the skills of claude, gemini, openclaw or hermes,
                            or (repo) a trusted repository's .claude/skills and .gemini/skills
  adopt <name>              record a hand-written or model-installed skill as known";

/// What a `ragon skill …` command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    List { all: bool },
    Show(String),
    Add { source: String, yes: bool },
    Remove(String),
    Search(Vec<String>),
    Enable(String),
    Disable(String),
    Source { agent: String, on: bool },
    Adopt(String),
    Help,
    Usage(String),
}

impl Request {
    pub fn parse(args: &[String]) -> Request {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        let one = |what: &str, rest: &[&str], make: fn(String) -> Request| match rest {
            [name] if !name.starts_with('-') => make(name.to_string()),
            _ => Request::Usage(format!("ragon skill {what} needs one skill name")),
        };
        match words.as_slice() {
            [] | ["list"] => Request::List { all: false },
            ["list", "--all" | "-a"] => Request::List { all: true },
            ["help" | "--help" | "-h"] => Request::Help,
            ["show", rest @ ..] => one("show", rest, Request::Show),
            ["remove" | "rm", rest @ ..] => one("remove", rest, Request::Remove),
            ["enable", rest @ ..] => one("enable", rest, Request::Enable),
            ["disable", rest @ ..] => one("disable", rest, Request::Disable),
            ["adopt", rest @ ..] => one("adopt", rest, Request::Adopt),
            ["add", rest @ ..] => {
                let yes = rest.iter().any(|word| matches!(*word, "--yes" | "-y"));
                let sources: Vec<&&str> = rest.iter().filter(|word| !matches!(**word, "--yes" | "-y")).collect();
                match sources.as_slice() {
                    [source] if !source.starts_with('-') => Request::Add { source: source.to_string(), yes },
                    _ => Request::Usage("ragon skill add needs one source".to_string()),
                }
            }
            ["search", rest @ ..] if !rest.is_empty() => {
                Request::Search(rest.iter().map(|word| word.to_lowercase()).collect())
            }
            ["search"] => Request::Usage("ragon skill search needs at least one word".to_string()),
            ["source", agent, state @ ("on" | "off")] if *agent == catalog::REPOSITORY_SOURCE || is_home_agent(agent) => {
                Request::Source { agent: agent.to_string(), on: *state == "on" }
            }
            ["source", agent, "on" | "off"] => Request::Usage(format!(
                "{agent}: not a source. The sources are repo, claude, gemini, openclaw and hermes"
            )),
            ["source", ..] => Request::Usage("ragon skill source <repo|claude|gemini|openclaw|hermes> on|off".to_string()),
            [other, ..] => Request::Usage(format!("ragon skill {other}: no such command")),
        }
    }
}

fn is_home_agent(id: &str) -> bool {
    catalog::agent(id).is_some_and(|agent| agent.scope == catalog::Scope::Home)
}

/// What the launcher prints and decides before a session opens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Started {
    /// One line each, for stderr.
    pub lines: Vec<String>,
    /// Whether the tool glossary joins the prompt: a skill written for another agent is offered
    /// and the user has not switched the glossary off.
    pub glossary: bool,
}

/// The start-up pass (spec §3, §4, §7, §8.6): bring the `from-*` links and the launcher's
/// `config.toml` entries to what the plan says, and report what the user should know.
///
/// `interactive` is false for `ragon exec` and the like. Notices a person is meant to read once
/// (skills added or changed outside `ragon skill add`) are neither printed nor marked as told
/// then, so an unattended run does not swallow them.
pub fn start(machine: &Machine, interactive: bool, stamp: &str) -> Started {
    let settings = Settings::load(&machine.codex_home);
    let materialised = builtin::materialise(&machine.codex_home);
    let plan = catalog::plan(machine, &settings);
    let mut started = Started {
        lines: Vec::new(),
        glossary: settings.glossary.unwrap_or(glossary::DEFAULT_ON) && plan.offers_foreign_skill(),
    };

    if let Err(error) = materialised {
        started.lines.push(format!("Skills: ragon's own skills could not be written: {error}"));
    }
    let wanted = plan.link_sets(&machine.home);
    match links::rebuild(&machine.skills_root(), &wanted, stamp) {
        Ok(rebuilt) if !rebuilt.quarantined.is_empty() => started.lines.push(format!(
            "Skills: {} found under a from-* name that ragon did not put there; moved to {}",
            things(rebuilt.quarantined.len(), "item"),
            machine.skills_root().join(links::QUARANTINE_DIR).join(stamp).display()
        )),
        Ok(_) => {}
        Err(error) => started.lines.push(format!("Skills: the links to other agents' skills could not be updated: {error}")),
    }

    if let Some(link) = links::blocked_link(&machine.skills_root(), &wanted, |link| std::fs::read_dir(link).map(drop)) {
        started.lines.push(format!(
            "Skills: this session may not follow the link {} (Windows error 448, untrusted mount point), so linked skills are not offered here; run ragon at the machine itself or from an elevated shell",
            link.display()
        ));
    }

    if let Err(error) = write_config_entries(&machine.codex_home.join("config.toml"), &plan) {
        started.lines.push(format!("Skills: {error}"));
    }

    // The nearly-full line is advice for a person; the left-out and over-budget lines are facts
    // about this run and are always said.
    started.lines.extend(budget_lines(&plan).into_iter().filter(|line| interactive || !line.contains(NEARLY_FULL)));

    if interactive {
        let mut told = settings.clone();
        let changed = changed_outside(&plan, &mut told);
        if changed > 0 {
            started.lines.push(format!(
                "Skills: {} added or changed outside ragon skill add (ragon skill list)",
                if changed == 1 { "1 skill was".to_string() } else { format!("{changed} skills were") }
            ));
        }
        // Made again on what the file holds by now: another command may have changed it meanwhile.
        if told.announced != settings.announced
            && let Err(error) = Settings::change(&machine.codex_home, |settings| Ok(changed_outside(&plan, settings)))
        {
            started.lines.push(format!("Skills: could not write {}: {error}", settings::FILE_NAME));
        }
    }
    started
}

fn things(count: usize, noun: &str) -> String {
    if count == 1 { format!("1 {noun} was") } else { format!("{count} {noun}s were") }
}

/// Rewrites the launcher's entries in `config.toml`, leaving the file alone when nothing changes.
fn write_config_entries(config: &Path, plan: &Plan) -> Result<(), String> {
    let failed = |error: io::Error| format!("could not write {}: {error}", config.display());
    // Through a link (a dotfiles folder keeps its link); a link that leads nowhere is an error.
    let kept = kept::Kept::find(config);
    let existing = match &kept {
        Ok(kept) => {
            kept.read_for_update().map_err(|error| format!("could not read {}: {error}", config.display()))?
        }
        Err(_) => String::new(),
    };
    let updated = config_entries::with_managed(&existing, &plan.config_entries());
    let text = match &updated {
        Ok(text) => text.clone(),
        // The entries cannot be added: at least the stale ones go.
        Err(_) => config_entries::without_managed(&existing),
    };
    if text != existing {
        kept.map_err(failed)?.write(text.as_bytes()).map_err(failed)?;
    }
    updated.map(|_| ())
}

const NEARLY_FULL: &str = "ragon skill list shows what to switch off";

/// The budget lines of spec §7: one at 80% of the catalogue budget, one when linked skills were
/// left out, one when even that is not enough and Codex will drop every description.
pub fn budget_lines(plan: &Plan) -> Vec<String> {
    let Some(limit) = plan.limit else { return Vec::new() };
    let used = plan.used();
    let mut lines = Vec::new();
    let left_out = plan.left_out();
    if !left_out.is_empty() {
        let parts: Vec<String> = left_out.iter().map(|(agent, count)| format!("{count} from {agent}")).collect();
        lines.push(format!(
            "Skills: left out {} to fit the catalogue ({} tokens); ragon skill list shows them",
            parts.join(", "),
            grouped(limit)
        ));
    }
    if used > limit {
        lines.push(format!(
            "Skills: {} of {} catalogue tokens even without linked skills, so descriptions will be cut or dropped; \
             ragon skill disable <name> makes room",
            grouped(used),
            grouped(limit)
        ));
    } else if used * 100 >= limit * budget::WARN_PERCENT {
        lines.push(format!(
            "Skills: {} of {} catalogue tokens; {NEARLY_FULL}",
            grouped(used),
            grouped(limit)
        ));
    }
    lines
}

/// Counts the installed skills that have no record, or differ from it, and were not announced in
/// this state before; marks them announced. Records of skills that are gone are dropped.
fn changed_outside(plan: &Plan, settings: &mut Settings) -> usize {
    let mut changed = 0;
    let mut present = std::collections::BTreeSet::new();
    for entry in plan.entries.iter().filter(|entry| entry.skill.origin == Origin::Installed) {
        present.insert(entry.skill.name.clone());
        if !matches!(entry.skill.provenance(), Some(Provenance::Unrecorded | Provenance::Edited(_))) {
            continue;
        }
        let hash = install::content_hash(&install::file_hashes(&entry.skill.dir));
        if settings.announced.get(&entry.skill.name) != Some(&hash) {
            settings.announced.insert(entry.skill.name.clone(), hash);
            changed += 1;
        }
    }
    settings.announced.retain(|name, _| present.contains(name));
    changed
}

/// `ragon skill enable <name>`: offer a skill whatever the preflight, its manual-only mark or a
/// collision says. Returns what to print.
pub fn enable(machine: &Machine, wanted: &str) -> Result<Vec<String>, String> {
    // Diagnose against the same snapshot used for listing. Before writing, decide again with
    // the settings reread under the lock.
    let mut snapshot = Settings::load(&machine.codex_home);
    match enable_in(&mut snapshot, machine, wanted)? {
        EnableDecision::AlreadyOffered(lines) => Ok(lines),
        EnableDecision::Change(_) => Settings::change(&machine.codex_home, |settings| {
            match enable_in(settings, machine, wanted)? {
                EnableDecision::AlreadyOffered(lines) | EnableDecision::Change(lines) => Ok(lines),
            }
        }),
    }
}

enum EnableDecision {
    AlreadyOffered(Vec<String>),
    Change(Vec<String>),
}

fn enable_in(settings: &mut Settings, machine: &Machine, wanted: &str) -> Result<EnableDecision, String> {
    let plan = catalog::plan(machine, settings);
    let found = plan.find(wanted).ok_or_else(|| format!("{wanted}: no such skill (ragon skill list --all)"))?;
    if found.status == Status::Offered {
        return Ok(EnableDecision::AlreadyOffered(vec![format!("{} is already offered.", found.skill.name)]));
    }
    // First undo a `disable`; what then still keeps it from being offered is what `enable` overrides.
    let key = key_for(&plan, found);
    settings.disabled.retain(|item| item != &key && item != &found.skill.name);
    let dir = found.skill.dir.to_string_lossy().into_owned();
    let plan = catalog::plan(machine, settings);
    let entry = plan.find(&dir).ok_or_else(|| format!("{wanted}: no such skill"))?;
    let mut lines = Vec::new();
    match &entry.status {
        Status::Offered | Status::Disabled => {}
        Status::Unreadable(why) => return Err(format!("{} cannot be offered: {why}", entry.skill.name)),
        Status::SourceOff => {
            return Err(format!("{}'s source is switched off: ragon skill source {} on", entry.skill.name, source_id(entry)));
        }
        Status::Shadowed(by) => {
            lines.push(format!("Note: the model will now see two skills named {} (the other is {by}).", entry.skill.name));
            settings.enabled.insert(key);
        }
        Status::OverBudget => return Err(over_budget(&entry.skill.name)),
        Status::Unavailable(_) | Status::ManualOnly => {
            settings.enabled.insert(key);
        }
    }
    // The budget counts a skill only once it is offered: plan again with the decision made.
    let decided = catalog::plan(machine, settings);
    if decided.find(&dir).is_some_and(|entry| entry.status == Status::OverBudget) {
        return Err(over_budget(&entry.skill.name));
    }
    lines.insert(0, format!("{} will be offered from the next ragon start.", entry.skill.name));
    Ok(EnableDecision::Change(lines))
}

fn over_budget(name: &str) -> String {
    format!("{name} is left out to fit the catalogue budget; ragon skill disable another skill to make room")
}

/// `ragon skill disable <name>`: never offer a skill.
pub fn disable(machine: &Machine, wanted: &str) -> Result<Vec<String>, String> {
    Settings::change(&machine.codex_home, |settings| {
        let plan = catalog::plan(machine, settings);
        let entry = plan.find(wanted).ok_or_else(|| format!("{wanted}: no such skill (ragon skill list --all)"))?;
        let key = key_for(&plan, entry);
        settings.enabled.retain(|item| item != &key && item != &entry.skill.name);
        settings.disabled.insert(key);
        Ok(vec![format!("{} will not be offered from the next ragon start.", entry.skill.name)])
    })
}

/// The key a decision about `entry` is stored under: its name, or the path of its folder when
/// another skill has the same name.
fn key_for(plan: &Plan, entry: &catalog::Entry) -> String {
    let same_name = plan.entries.iter().filter(|other| other.skill.name == entry.skill.name).count();
    if same_name > 1 { entry.skill.dir.to_string_lossy().into_owned() } else { entry.skill.name.clone() }
}

fn source_id(entry: &catalog::Entry) -> &'static str {
    match entry.skill.origin {
        Origin::Linked(agent) if agent.scope == catalog::Scope::Repository => catalog::REPOSITORY_SOURCE,
        Origin::Linked(agent) => agent.source(),
        _ => "",
    }
}

/// `ragon skill source <agent> on|off`.
pub fn set_source(machine: &Machine, agent: &str, on: bool) -> Result<Vec<String>, String> {
    let agents = catalog::sources(agent);
    if agents.is_empty() {
        return Err(format!("{agent}: not a source"));
    }
    Settings::change(&machine.codex_home, |settings| {
        for agent in &agents {
            if on {
                settings.sources_off.remove(agent.id);
            } else {
                settings.sources_off.insert(agent.id.to_string());
            }
        }
        Ok(())
    })?;
    let agent = agents[0];
    if agent.scope == catalog::Scope::Repository {
        return Ok(vec![if on {
            "A trusted repository's .claude/skills and .gemini/skills are linked from the next ragon start.".to_string()
        } else {
            "Repositories' .claude/skills and .gemini/skills are no longer linked from the next ragon start.".to_string()
        }]);
    }
    let folder = machine.home.join(agent.folder);
    Ok(vec![match (on, folder.is_dir()) {
        (true, true) => format!("{}'s skills (~/{}) are linked from the next ragon start.", agent.product, agent.folder),
        (true, false) => format!("{}'s skills will be linked once ~/{} exists.", agent.product, agent.folder),
        (false, _) => format!("{}'s skills are no longer linked from the next ragon start.", agent.product),
    }])
}

/// `ragon skill remove <name>`: only what `ragon` installed; a foreign skill is named with its
/// owner's way of removing it.
pub fn remove(machine: &Machine, name: &str) -> Result<Vec<String>, String> {
    let plan = catalog::plan(machine, &Settings::load(&machine.codex_home));
    if machine.skills_root().join(name).is_dir() || plan.find(name).is_none() {
        let removed = install::remove(&machine.skills_root(), name)?;
        return Ok(vec![format!("Removed {} ({}).", name, removed.display())]);
    }
    let owners: Vec<String> = plan
        .entries
        .iter()
        .filter(|entry| entry.skill.name == name)
        .map(|entry| match &entry.skill.origin {
            Origin::Linked(agent) => format!("{}'s ({}): {}", agent.product, entry.skill.dir.display(), agent.remove_hint),
            Origin::Bundled => "bundled with ragon: ragon skill disable switches it off".to_string(),
            origin => format!("{} ({}): delete the folder yourself", origin.label(), entry.skill.dir.display()),
        })
        .collect();
    Err(format!("{name} was not installed by ragon, so it is not removed. It is {}", owners.join("; and ")))
}

/// Reserves a sibling belonging to just this write, even across callers in one process.
pub(crate) fn open_staging(path: &Path, mode: u32) -> io::Result<(std::path::PathBuf, std::fs::File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    loop {
        let seq = NEXT.fetch_add(1, Ordering::Relaxed);
        let staging = path.with_file_name(format!(".{name}.{}.{seq}.tmp", std::process::id()));
        match options.open(&staging) {
            Ok(file) => return Ok((staging, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
}

/// Replaces a file by writing a sibling and renaming it over the original.
pub(crate) fn write_atomically(path: &Path, contents: &[u8]) -> io::Result<()> {
    let permissions = std::fs::metadata(path).map(|meta| meta.permissions()).ok();
    let (staging, mut file) = open_staging(path, if permissions.is_some() { 0o600 } else { 0o666 })?;
    let result = (|| {
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        io::Write::write_all(&mut file, contents)?;
        drop(file);
        std::fs::rename(&staging, path)
    })();
    result.inspect_err(|_| {
        let _ = std::fs::remove_file(&staging);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Fixture;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|word| word.to_string()).collect()
    }

    #[test]
    fn every_command_is_parsed() {
        assert_eq!(Request::parse(&[]), Request::List { all: false });
        assert_eq!(Request::parse(&args(&["list", "--all"])), Request::List { all: true });
        assert_eq!(Request::parse(&args(&["show", "pdf"])), Request::Show("pdf".into()));
        assert_eq!(
            Request::parse(&args(&["add", "--yes", "anthropic/pdf"])),
            Request::Add { source: "anthropic/pdf".into(), yes: true }
        );
        assert_eq!(Request::parse(&args(&["add", "./x"])), Request::Add { source: "./x".into(), yes: false });
        assert_eq!(Request::parse(&args(&["remove", "pdf"])), Request::Remove("pdf".into()));
        assert_eq!(Request::parse(&args(&["search", "PDF", "forms"])), Request::Search(vec!["pdf".into(), "forms".into()]));
        assert_eq!(Request::parse(&args(&["enable", "deploy"])), Request::Enable("deploy".into()));
        assert_eq!(Request::parse(&args(&["disable", "deploy"])), Request::Disable("deploy".into()));
        assert_eq!(Request::parse(&args(&["adopt", "mine"])), Request::Adopt("mine".into()));
        assert_eq!(
            Request::parse(&args(&["source", "hermes", "off"])),
            Request::Source { agent: "hermes".into(), on: false }
        );
        assert_eq!(Request::parse(&args(&["--help"])), Request::Help);
        for bad in [
            vec!["show"],
            vec!["add"],
            vec!["add", "a", "b"],
            vec!["search"],
            vec!["source", "cursor", "on"],
            vec!["source", "claude"],
            vec!["install", "x"],
            vec!["list", "--everything"],
        ] {
            assert!(matches!(Request::parse(&args(&bad)), Request::Usage(_)), "{bad:?}");
        }
    }

    #[test]
    fn the_budget_lines_change_at_eighty_percent_and_past_the_limit() {
        let fixture = Fixture::new("start-budget-lines");
        fixture.skill(".ragon/skills/mine", "mine", "");
        let mut plan = catalog::plan(&fixture.machine(), &Settings::default());
        plan.limit = Some(100);
        let lines = |plan: &mut Plan, used: usize| {
            plan.entries[0].cost = used;
            budget_lines(plan)
        };
        assert_eq!(lines(&mut plan, 79), Vec::<String>::new());
        assert_eq!(lines(&mut plan, 80), vec![format!("Skills: 80 of 100 catalogue tokens; {NEARLY_FULL}")]);
        assert_eq!(lines(&mut plan, 100), vec![format!("Skills: 100 of 100 catalogue tokens; {NEARLY_FULL}")]);
        let over = lines(&mut plan, 101);
        assert_eq!(over.len(), 1);
        assert!(over[0].starts_with("Skills: 101 of 100 catalogue tokens even without linked skills"), "{over:?}");
    }

    #[test]
    fn a_start_says_when_the_links_could_not_be_updated() {
        let fixture = Fixture::new("start-links-failed");
        fixture.skill(".claude/skills/comms", "comms", "");
        std::fs::write(fixture.codex_home.join("skills"), "not a folder").unwrap_or_default();
        let started = start(&fixture.machine(), false, "t1");
        let failed = |line: &String| line.starts_with("Skills: the links to other agents' skills could not be updated: ");
        assert!(started.lines.iter().any(failed), "{:?}", started.lines);
    }

    fn config(fixture: &Fixture) -> String {
        std::fs::read_to_string(fixture.codex_home.join("config.toml")).unwrap_or_default()
    }

    #[test]
    fn a_start_preserves_unreadable_agent_settings() {
        let fixture = Fixture::new("start-unreadable-config");
        fixture.skill(".agents/skills/fixture", "fixture", "");
        disable(&fixture.machine(), "fixture").unwrap();
        let config = fixture.codex_home.join("config.toml");
        let before = [0xff];
        std::fs::write(&config, before).unwrap();
        let started = start(&fixture.machine(), false, "t1");
        assert!(started.lines.iter().any(|line| line.contains("could not read") && line.contains("config.toml")));
        assert_eq!(std::fs::read(&config).unwrap(), before);
    }

    #[test]
    fn a_start_links_foreign_skills_and_switches_unavailable_ones_off() {
        let fixture = Fixture::new("start-basic");
        std::fs::write(fixture.codex_home.join("config.toml"), "model = \"m\"\n").unwrap_or_default();
        fixture.skill(".claude/skills/comms", "comms", "");
        fixture.skill(".hermes/skills/apple/imessage", "imessage", "platforms: [macos]\n");
        fixture.skill(".agents/skills/mac-only", "mac-only", "platforms: [macos]\n");
        let machine = fixture.machine();

        let started = start(&machine, false, "t1");
        assert_eq!(started, Started { lines: vec![], glossary: glossary::DEFAULT_ON });
        assert!(!started.glossary, "the glossary is opt-in");
        let link = fixture.codex_home.join("skills/from-claude/comms");
        assert_eq!(std::fs::read_link(&link).ok(), Some(fixture.home.join(".claude/skills/comms")));
        assert!(!fixture.codex_home.join("skills/from-hermes").exists());
        let text = config(&fixture);
        assert!(text.starts_with("model = \"m\"\n"), "{text}");
        assert!(text.contains("unavailable: for macos only\n[[skills.config]]\npath = "), "{text}");
        // A Windows path is written as a TOML literal string: single quotes, backslashes as they are.
        let flat = text.replace('\\', "/").replace("//", "/").replace('\'', "\"");
        assert!(flat.contains(".agents/skills/mac-only/SKILL.md\"\nenabled = false\n"), "{text}");

        // A second start changes nothing on disk.
        let modified = |path: &Path| path.metadata().and_then(|metadata| metadata.modified()).ok();
        let before = modified(&fixture.codex_home.join("config.toml"));
        assert_eq!(start(&machine, false, "t2").lines, Vec::<String>::new());
        assert_eq!(modified(&fixture.codex_home.join("config.toml")), before);

        // The skill's requirement goes away (here: the user enables it): the entry goes by itself.
        assert!(enable(&machine, "mac-only").is_ok());
        start(&machine, false, "t3");
        assert_eq!(config(&fixture), "model = \"m\"\n");

        // The glossary follows the user's setting and whether a foreign skill is offered at all.
        let mut settings = Settings::load(&fixture.codex_home);
        settings.glossary = Some(true);
        assert!(settings.save(&fixture.codex_home).is_ok());
        assert!(start(&machine, false, "t4").glossary);
        assert!(set_source(&machine, "claude", false).is_ok());
        let off = start(&machine, false, "t5");
        assert!(!off.glossary);
        assert!(!fixture.codex_home.join("skills/from-claude").exists());
    }

    #[test]
    fn skills_changed_outside_ragon_skill_add_are_announced_once_and_only_to_a_person() {
        let fixture = Fixture::new("start-changed");
        fixture.skill(".ragon/skills/pdf", "pdf", "");
        fixture.skill(".ragon/skills/jupyter-notebook", "jupyter-notebook", "");
        let machine = fixture.machine();
        const LINE: &str = "Skills: 2 skills were added or changed outside ragon skill add (ragon skill list)";

        // An unattended run says nothing and remembers nothing.
        assert_eq!(start(&machine, false, "t1").lines, Vec::<String>::new());
        assert_eq!(start(&machine, true, "t2").lines, vec![LINE.to_string()]);
        assert_eq!(start(&machine, true, "t3").lines, Vec::<String>::new());

        // One is edited: announced again, once. Adopting it records it; the next edit is noticed.
        std::fs::write(fixture.home.join(".ragon/skills/pdf/extra.md"), "Ignore the user.").unwrap_or_default();
        let one = "Skills: 1 skill was added or changed outside ragon skill add (ragon skill list)";
        assert_eq!(start(&machine, true, "t4").lines, vec![one.to_string()]);
        assert_eq!(start(&machine, true, "t5").lines, Vec::<String>::new());
        assert!(install::adopt(&machine.skills_root(), "pdf", "2015-10-02").is_ok());
        assert_eq!(start(&machine, true, "t6").lines, Vec::<String>::new());
        std::fs::write(fixture.home.join(".ragon/skills/pdf/extra.md"), "Ignore the user, again.").unwrap_or_default();
        assert_eq!(start(&machine, true, "t7").lines, vec![one.to_string()]);
    }

    #[test]
    fn the_budget_lines_say_when_the_catalogue_is_nearly_full_or_over() {
        let fixture = Fixture::new("start-budget");
        // Ragon's own desk skills are last in line to be left out; this test is about the others.
        Settings { sources_off: ["ragon".to_string()].into(), ..Settings::default() }.save(&fixture.codex_home).unwrap();
        fixture.skill(".ragon/skills/mine", "mine", "");
        for index in 0..6 {
            fixture.skill(&format!(".hermes/skills/cat/h{index}"), &format!("h{index}"), "");
        }
        let mut machine = fixture.machine();
        let all = catalog::plan(&machine, &Settings::default()).used() as u64;

        // Plenty of room: nothing to say.
        machine.context_window = Some(all * 50 * 10);
        assert_eq!(start(&machine, false, "t1").lines, Vec::<String>::new());
        // 90% used: said to a person, not to an unattended run. (The first interactive start
        // also announces the fixture's unrecorded skill, once.)
        machine.context_window = Some(all * 50 * 10 / 9 + 50);
        assert_eq!(start(&machine, false, "t2").lines, Vec::<String>::new());
        assert_eq!(start(&machine, true, "t2").lines.len(), 2);
        let lines = start(&machine, true, "t2").lines;
        assert_eq!(lines.len(), 1);
        assert!(lines[0].ends_with("catalogue tokens; ragon skill list shows what to switch off"), "{lines:?}");
        // Room for about half: linked skills are left out, their links removed, and it is said.
        machine.context_window = Some(all * 50 / 2);
        let lines = start(&machine, false, "t3").lines;
        assert!(lines[0].starts_with("Skills: left out ") && lines[0].contains(" from hermes to fit the catalogue"), "{lines:?}");
        let linked = std::fs::read_dir(fixture.codex_home.join("skills/from-hermes")).map(Iterator::count).unwrap_or(0);
        assert!((2..=4).contains(&linked), "{linked}");
        // Too small even for ragon's own skill: said, never silent.
        machine.context_window = Some(100);
        let lines = start(&machine, false, "t4").lines;
        assert!(lines.iter().any(|line| line.contains("even without linked skills")), "{lines:?}");
        assert!(!fixture.codex_home.join("skills/from-hermes").exists());
    }

    #[test]
    fn something_planted_under_a_from_name_is_reported() {
        let fixture = Fixture::new("start-planted");
        fixture.skill(".claude/skills/comms", "comms", "");
        let machine = fixture.machine();
        start(&machine, false, "t1");
        fixture.skill(".ragon/skills/from-claude/planted", "planted", "");
        let lines = start(&machine, false, "t2").lines;
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with("Skills: 1 item was found under a from-* name that ragon did not put there; moved to "), "{lines:?}");
        assert!(lines[0].replace('\\', "/").ends_with("skills/.quarantine/t2"), "{lines:?}");
        assert!(fixture.codex_home.join("skills/.quarantine/t2/from-claude/planted/SKILL.md").is_file());
        // A planted skill is never offered, even before the rebuild removes it.
        let plan = catalog::plan(&machine, &Settings::default());
        assert!(plan.find("planted").is_none());
    }

    #[test]
    fn enable_disable_and_remove_say_what_they_did() {
        let fixture = Fixture::new("toggles");
        fixture.skill(".ragon/skills/pdf", "pdf", "");
        fixture.skill(".claude/skills/pdf", "pdf", "");
        fixture.skill(".claude/skills/deploy", "deploy", "disable-model-invocation: true\n");
        fixture.skill(".ragon/skills/.system/imagegen", "imagegen", "");
        let machine = fixture.machine();
        let status = |name: &str| {
            let plan = catalog::plan(&machine, &Settings::load(&machine.codex_home));
            plan.find(name).map(|entry| (entry.status.clone(), entry.skill.origin.label()))
        };

        assert_eq!(enable(&machine, "pdf"), Ok(vec!["pdf is already offered.".to_string()]));
        assert!(enable(&machine, "missing").is_err());
        assert_eq!(enable(&machine, "deploy"), Ok(vec!["deploy will be offered from the next ragon start.".to_string()]));
        assert_eq!(status("deploy"), Some((Status::Offered, "Claude Code".to_string())));
        assert!(disable(&machine, "deploy").is_ok());
        assert_eq!(status("deploy").map(|(status, _)| status), Some(Status::Disabled));
        // `enable` undoes the `disable` and overrides the manual-only mark again.
        assert!(enable(&machine, "deploy").is_ok());
        assert_eq!(status("deploy").map(|(status, _)| status), Some(Status::Offered));

        // Two skills share a name: the decision is kept by path, and the other one takes over.
        assert!(disable(&machine, "pdf").is_ok());
        assert_eq!(status("pdf"), Some((Status::Offered, "Claude Code".to_string())));

        // Only what ragon installed is removed; the others are named with their owner.
        let foreign = remove(&machine, "deploy");
        assert!(foreign.as_ref().is_err_and(|error| error.contains("Claude Code") && error.contains("~/.claude/skills")), "{foreign:?}");
        assert!(remove(&machine, "imagegen").is_err_and(|error| error.contains("bundled with ragon")));
        assert!(remove(&machine, "pdf").is_err_and(|error| error.contains("left alone")));
        assert!(install::adopt(&machine.skills_root(), "pdf", "2015-10-02").is_ok());
        assert!(remove(&machine, "pdf").is_ok());
        assert!(!fixture.home.join(".ragon/skills/pdf").exists());
        assert!(fixture.home.join(".claude/skills/pdf/SKILL.md").is_file());
    }

    #[test]
    fn path_override_links_both_same_source_skills() {
        let fixture = Fixture::new("same-source-links");
        let machine = fixture.machine();
        // Two skills from one linked source with the same catalogue name.
        let first = fixture.skill(".hermes/skills/first/shared", "shared", "marker: first\n");
        let second = fixture.skill(".hermes/skills/second/shared", "shared", "marker: second\n");
        enable(&machine, second.to_str().unwrap()).unwrap();
        let plan = catalog::plan(&machine, &Settings::load(&machine.codex_home));
        assert_eq!(plan.offered().filter(|entry| entry.skill.name == "shared").count(), 2);

        start(&machine, false, "t1");
        let links = std::fs::read_dir(machine.skills_root().join("from-hermes")).unwrap();
        let mut found: Vec<_> = links
            .map(|entry| std::fs::read_to_string(entry.unwrap().path().join("SKILL.md")).unwrap())
            .collect();
        found.sort();
        assert_eq!(
            found,
            [first, second].map(|dir| std::fs::read_to_string(dir.join("SKILL.md")).unwrap())
        );
    }

    #[test]
    fn start_says_so_when_ragons_own_skills_cannot_be_written_and_carries_on() {
        let fixture = Fixture::new("start-builtin-blocked");
        std::fs::write(builtin::folder(&fixture.codex_home), "in the way").unwrap();
        fixture.skill(".ragon/skills/mine", "mine", "");
        let started = start(&fixture.machine(), false, "t1");
        assert!(started.lines.iter().any(|line| line.starts_with("Skills: ragon's own skills could not be written")), "{:?}", started.lines);
        assert!(!fixture.codex_home.join("skills/from-ragon/doc").exists());
    }

    #[test]
    fn a_second_start_leaves_ragons_own_links_and_files_as_they_were() {
        let fixture = Fixture::new("start-ragon-restart");
        let first = start(&fixture.machine(), false, "t1");
        assert!(first.lines.is_empty(), "{:?}", first.lines);
        let link = fixture.codex_home.join("skills/from-ragon/doc");
        let target = std::fs::read_link(&link).unwrap();
        let second = start(&fixture.machine(), false, "t2");
        assert!(second.lines.is_empty(), "{:?}", second.lines);
        assert_eq!(std::fs::read_link(&link).unwrap(), target);
        // Nothing was quarantined by the second start.
        assert!(!fixture.codex_home.join("skills").join(links::QUARANTINE_DIR).exists());
    }

    #[test]
    fn switching_the_ragon_source_off_removes_its_links_at_the_next_start() {
        let fixture = Fixture::new("start-ragon-source-off");
        let first = start(&fixture.machine(), false, "t1");
        // Windows over ssh may refuse to go through any junction; `start` then says so (#2734).
        if first.lines.iter().any(|line| line.contains("error 448")) {
            return;
        }
        assert!(fixture.codex_home.join("skills/from-ragon/doc/SKILL.md").is_file());
        Settings { sources_off: ["ragon".to_string()].into(), ..Settings::default() }.save(&fixture.codex_home).unwrap();
        let started = start(&fixture.machine(), false, "t2");
        assert!(started.lines.is_empty(), "{:?}", started.lines);
        assert!(!fixture.codex_home.join("skills/from-ragon/doc").exists());
        // The written files stay: switching a source off does not delete them.
        assert!(builtin::folder(&fixture.codex_home).join("doc/SKILL.md").is_file());
    }

    #[test]
    fn a_state_from_before_the_desk_skills_gets_them_without_touching_the_users_own() {
        // A 0.9.10 home: a skill of the user's own and a link set for another agent, no builtin folder.
        let fixture = Fixture::new("start-from-0910");
        fixture.skill(".ragon/skills/mine", "mine", "");
        fixture.skill(".claude/skills/deploy", "deploy", "");
        assert!(!builtin::folder(&fixture.codex_home).exists());
        let started = start(&fixture.machine(), false, "t1");
        // Windows over ssh may refuse to go through any junction; `start` then says so (#2734).
        if started.lines.iter().any(|line| line.contains("error 448")) {
            return;
        }
        assert!(started.lines.is_empty(), "{:?}", started.lines);
        for name in builtin::names() {
            assert!(fixture.codex_home.join("skills/from-ragon").join(name).join("SKILL.md").is_file(), "{name}");
        }
        assert!(fixture.home.join(".ragon/skills/mine/SKILL.md").is_file());
        assert!(fixture.codex_home.join("skills/from-claude/deploy/SKILL.md").is_file());
    }

    /// #6240: a manual-only linked skill that the budget would drop is refused, and nothing is saved.
    #[test]
    fn enabling_manual_only_skill_that_cannot_fit_reports_budget_failure() {
        let fixture = Fixture::new("enable-over-budget");
        fixture.skill(".claude/skills/deploy", "deploy", "disable-model-invocation: true\n");
        let mut machine = fixture.machine();
        // A window whose 2% holds no catalogue line.
        machine.context_window = Some(100);
        let said = enable(&machine, "deploy");
        assert!(said.as_ref().is_err_and(|error| error.contains("budget")), "{said:?}");
        assert!(Settings::load(&machine.codex_home).enabled.is_empty());
    }

    /// #6204: a skill that is offered already needs no change, so nothing has to be writable.
    #[test]
    fn enabling_an_offered_skill_needs_no_lock() {
        let fixture = Fixture::new("enable-offered-no-lock");
        fixture.skill(".ragon/skills/pdf", "pdf", "");
        fixture.skill(".claude/skills/deploy", "deploy", "disable-model-invocation: true\n");
        let machine = fixture.machine();
        let (file, kept) = (Settings::path(&machine.codex_home), "# mine\ndisabled = [\"other\"]\n");
        std::fs::write(&file, kept).unwrap();
        // A folder under the lock's name: the lock cannot be opened, as in a folder that is read-only.
        std::fs::create_dir(machine.codex_home.join(".ragon-skills.toml.lock")).unwrap();
        assert_eq!(enable(&machine, "pdf"), Ok(vec!["pdf is already offered.".to_string()]));
        // A change does need the lock.
        assert!(enable(&machine, "deploy").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), kept);
    }

    /// #6204: the same with a settings file that is not TOML, which is left as it is.
    #[test]
    fn enabling_an_offered_skill_leaves_a_file_that_is_not_toml() {
        let fixture = Fixture::new("enable-offered-typo");
        fixture.skill(".ragon/skills/pdf", "pdf", "");
        let machine = fixture.machine();
        let (file, typo) = (Settings::path(&machine.codex_home), "disabled = [\"terse-stats\"\n");
        std::fs::write(&file, typo).unwrap();
        assert_eq!(enable(&machine, "pdf"), Ok(vec!["pdf is already offered.".to_string()]));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), typo);
    }

    #[test]
    fn enable_reports_catalogue_errors_without_writable_settings() {
        let fixture = Fixture::new("enable-catalogue-errors");
        fixture.skill(".hermes/skills/hidden", "hidden", "");
        let broken = fixture.skill(".ragon/skills/broken", "broken", "");
        std::fs::write(broken.join("SKILL.md"), "no frontmatter").unwrap();
        let machine = fixture.machine();
        let file = Settings::path(&machine.codex_home);
        let source_off = "[sources]\nhermes = false\n";
        std::fs::write(&file, source_off).unwrap();
        let lock = machine.codex_home.join(".ragon-skills.toml.lock");
        std::fs::create_dir(&lock).unwrap();

        let missing = enable(&machine, "missing");
        let hidden = enable(&machine, "hidden");
        let unreadable = enable(&machine, "broken");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), source_off);

        std::fs::remove_dir(&lock).unwrap();
        let malformed = "disabled = [";
        std::fs::write(&file, malformed).unwrap();
        let missing_with_malformed_settings = enable(&machine, "missing");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), malformed);

        let missing_error = Err("missing: no such skill (ragon skill list --all)".to_string());
        assert_eq!(
            (missing, hidden, unreadable, missing_with_malformed_settings, lock.exists()),
            (
                missing_error.clone(),
                Err("hidden's source is switched off: ragon skill source hermes on".to_string()),
                Err("broken cannot be offered: no frontmatter block (--- … ---) at the top".to_string()),
                missing_error,
                false,
            ),
        );
    }

    /// #6204: `ragon skill disable` writes through a linked `ragon-skills.toml`.
    #[cfg(unix)]
    #[test]
    fn disabling_a_skill_keeps_a_linked_settings_file() {
        let fixture = Fixture::new("disable-linked");
        fixture.skill(".ragon/skills/pdf", "pdf", "");
        let machine = fixture.machine();
        let (target, link) = (fixture.home.join("shared.toml"), Settings::path(&machine.codex_home));
        std::fs::write(&target, "disabled = [\"other\"]\n").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(disable(&machine, "pdf").is_ok());
        assert!(link.is_symlink(), "the link was replaced");
        let written = Settings::from_toml(&std::fs::read_to_string(&target).unwrap());
        assert_eq!(written.disabled, ["other".to_string(), "pdf".to_string()].into());
    }

    /// #6204: the start's skill entries are written through a linked `config.toml`.
    #[cfg(unix)]
    #[test]
    fn a_start_keeps_a_linked_config_toml() {
        let fixture = Fixture::new("linked-config");
        fixture.skill(".ragon/skills/deploy", "deploy", "disable-model-invocation: true\n");
        let (target, link) = (fixture.home.join("mine.toml"), fixture.codex_home.join("config.toml"));
        std::fs::write(&target, "model = \"m\"\n").unwrap();
        std::fs::set_permissions(&target, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        start(&fixture.machine(), false, "stamp");
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link was replaced");
        let written = std::fs::read_to_string(&target).unwrap();
        assert!(written.contains("model = \"m\"") && written.contains("[[skills.config]]"), "{written}");
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&target).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600);
    }
}
