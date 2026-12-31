//! What `ragon skill list` and `ragon skill show` print.

use std::path::Path;

use crate::budget::grouped;
use crate::catalog::AGENTS;
use crate::catalog::Entry;
use crate::catalog::Machine;
use crate::catalog::Origin;
use crate::catalog::Plan;
use crate::catalog::REPOSITORY_SOURCE;
use crate::catalog::Scope;
use crate::catalog::Status;
use crate::install;
use crate::install::Provenance;
use crate::settings::Settings;

/// `/home/me/.claude/skills/x` as `~/.claude/skills/x`, with `/` after the `~` on Windows too,
/// as the fixed folder names beside it are written. Both are compared without Windows' verbatim
/// `\\?\` prefix, which only a resolved path carries.
pub fn short_path(path: &Path, home: &Path) -> String {
    let path = crate::links::plain_path(path);
    let home = crate::links::plain_path(home);
    match path.strip_prefix(&home) {
        Ok(rest) if !home.as_os_str().is_empty() => {
            let parts: Vec<String> = rest.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
            format!("~/{}", parts.join("/"))
        }
        _ => path.display().to_string(),
    }
}

fn first_line(text: &str, width: usize) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if line.chars().count() > width {
        format!("{}…", line.chars().take(width.saturating_sub(1)).collect::<String>())
    } else {
        line.to_string()
    }
}

/// Where an installed skill came from, in a few words.
fn provenance_words(provenance: Option<&Provenance>) -> String {
    match provenance {
        Some(Provenance::Recorded(origin)) => origin_words(origin),
        Some(Provenance::Edited(origin)) => format!("{}, edited since", origin_words(origin)),
        Some(Provenance::Unrecorded) => "not installed by ragon skill add".to_string(),
        None => String::new(),
    }
}

fn origin_words(origin: &install::Origin) -> String {
    match (&origin.commit, &origin.version) {
        (Some(commit), _) => format!("{}@{}", origin.source, &commit[..commit.len().min(7)]),
        (None, Some(version)) => format!("{} {version}", origin.source),
        (None, None) => origin.source.clone(),
    }
}

/// `ragon skill list`: what the model is offered, by source, then what it is not and why.
/// `all` adds the skills a higher-precedence one shadows and those of a switched-off source.
pub fn list(plan: &Plan, machine: &Machine, settings: &Settings, all: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let offered = plan.offered().count();
    lines.push(match plan.limit {
        Some(limit) => format!(
            "Skills the model is offered: {offered} ({} of {} catalogue tokens)",
            grouped(plan.used()),
            grouped(limit)
        ),
        None => format!("Skills the model is offered: {offered} ({} catalogue tokens)", grouped(plan.used())),
    });

    let overlaps = overlaps(plan);
    let width = plan.entries.iter().map(|entry| entry.skill.name.chars().count()).max().unwrap_or(0).min(32);
    let mut groups: Vec<(Origin, String)> = vec![
        (Origin::Repository, "This repository (.agents/skills, .codex/skills)".to_string()),
        (Origin::Installed, format!("ragon ({})", short_path(&machine.skills_root(), &machine.home))),
        (Origin::SharedAgents, "~/.agents/skills (shared with Gemini CLI and OpenClaw)".to_string()),
    ];
    for agent in AGENTS {
        let title = match agent.scope {
            Scope::Home | Scope::Plugins => format!("{} (~/{}, linked as from-{})", agent.product, agent.folder, agent.id),
            Scope::Builtin => format!("{} (linked as from-{})", agent.product, agent.id),
            Scope::Repository => {
                let capitalised = agent.product.replacen("this", "This", 1);
                format!("{capitalised} (linked as from-{}, because the repository is trusted)", agent.id)
            }
        };
        groups.push((Origin::Linked(agent), title));
    }
    groups.push((Origin::Bundled, "Bundled with ragon".to_string()));
    for (origin, title) in groups {
        let entries: Vec<&Entry> = plan.offered().filter(|entry| entry.skill.origin == origin).collect();
        if entries.is_empty() {
            continue;
        }
        lines.push(String::new());
        lines.push(title);
        for entry in entries {
            let mut extras: Vec<String> = Vec::new();
            let provenance = provenance_words(entry.skill.provenance().as_ref());
            if !provenance.is_empty() {
                extras.push(provenance);
            }
            extras.extend(entry.notes.iter().cloned());
            if let Some(overlap) = overlaps.get(entry.skill.name.as_str()) {
                extras.push(overlap.clone());
            }
            let extras = if extras.is_empty() { String::new() } else { format!("  [{}]", extras.join("; ")) };
            lines.push(format!(
                "  {:<width$}  {}{extras}",
                entry.skill.name,
                first_line(entry.skill.description(), 60),
            ));
        }
    }

    let withheld: Vec<&Entry> = plan
        .entries
        .iter()
        .filter(|entry| match entry.status {
            Status::Offered => false,
            Status::Shadowed(_) | Status::SourceOff => all,
            _ => true,
        })
        .collect();
    if !withheld.is_empty() {
        lines.push(String::new());
        lines.push("Not offered".to_string());
        for entry in &withheld {
            let hint = match entry.status {
                Status::Unavailable(_) | Status::ManualOnly | Status::Shadowed(_) => {
                    format!(" (ragon skill enable {})", entry.skill.name)
                }
                _ => String::new(),
            };
            lines.push(format!(
                "  {:<width$}  {}: {}{hint}",
                entry.skill.name,
                entry.skill.origin.label(),
                entry.status.reason(),
            ));
        }
    }
    let hidden = plan
        .entries
        .iter()
        .filter(|entry| matches!(entry.status, Status::Shadowed(_) | Status::SourceOff))
        .count();
    if !all && hidden > 0 {
        lines.push(String::new());
        lines.push(format!("{hidden} more shadowed or from a switched-off source: ragon skill list --all"));
    }

    lines.push(String::new());
    let mut sources = vec![format!("{REPOSITORY_SOURCE} {}", repository_state(plan, settings))];
    sources.extend(AGENTS.iter().filter(|agent| agent.scope == Scope::Home).map(|agent| {
        let state = if settings.sources_off.contains(agent.id) {
            "off"
        } else if machine.home.join(agent.folder).is_dir() {
            "on"
        } else {
            "on, no folder"
        };
        format!("{} {state}", agent.id)
    }));
    lines.push(format!("Linked sources: {} (ragon skill source <agent> on|off)", sources.join("; ")));
    if let Some(repository) = plan.repository.as_ref().filter(|repository| !repository.trusted) {
        lines.push(format!(
            "{} has skills for other agents (.claude/skills or .gemini/skills); they are linked once you trust \
             the repository in ragon (its trust prompt, or [projects.\"{}\"] trust_level = \"trusted\" in config.toml).",
            short_path(&repository.root, &machine.home),
            repository.root.display()
        ));
    }
    printable(lines)
}

/// The file types the overlap mark looks for.
const OFFICE_EXTENSIONS: [&str; 6] = [".docx", ".xlsx", ".csv", ".tsv", ".pptx", ".pdf"];

/// The office and PDF extensions a description names, in the order above.
fn office_extensions(description: &str) -> Vec<&'static str> {
    let text = description.to_lowercase();
    let named = |extension: &str| {
        text.match_indices(extension)
            .any(|(at, found)| !text[at + found.len()..].chars().next().is_some_and(|next| next.is_alphanumeric()))
    };
    OFFICE_EXTENSIONS.into_iter().filter(|extension| named(extension)).collect()
}

/// For each offered skill, a note when another offered skill of a different name names the same
/// office or PDF extensions: `overlaps docx on .docx`. The model picks between them by
/// description, and `ragon skill disable <name>` keeps one (desk-work spec §3.2).
fn overlaps(plan: &Plan) -> std::collections::BTreeMap<&str, String> {
    let found: Vec<(&str, Vec<&'static str>)> = plan
        .offered()
        .map(|entry| (entry.skill.name.as_str(), office_extensions(entry.skill.description())))
        .filter(|(_, extensions)| !extensions.is_empty())
        .collect();
    let mut notes = std::collections::BTreeMap::new();
    for (name, extensions) in &found {
        let mut parts: Vec<String> = Vec::new();
        for (other, other_extensions) in &found {
            let shared: Vec<&str> = extensions.iter().copied().filter(|extension| other_extensions.contains(extension)).collect();
            if other != name && !shared.is_empty() {
                parts.push(format!("{other} on {}", shared.join(", ")));
            }
        }
        if !parts.is_empty() {
            notes.insert(*name, format!("overlaps {}", parts.join("; ")));
        }
    }
    notes
}

/// `on`, `off`, `not trusted` or `on, no folder` for the repository's foreign skill folders.
fn repository_state(plan: &Plan, settings: &Settings) -> &'static str {
    let off = AGENTS
        .iter()
        .filter(|agent| agent.scope == Scope::Repository)
        .all(|agent| settings.sources_off.contains(agent.id));
    match &plan.repository {
        _ if off => "off",
        Some(repository) if repository.trusted => "on",
        Some(_) => "on, not trusted",
        None => "on, no folder",
    }
}

/// `ragon skill show <name>`: what the model will see of one skill, and what it ships.
pub fn show(entry: &Entry, machine: &Machine) -> Vec<String> {
    let skill = &entry.skill;
    let mut lines = vec![format!("{}: {}", skill.name, entry.status.reason())];
    let place = match &skill.origin {
        Origin::Linked(agent) if agent.scope == Scope::Repository => format!(
            "{} ({}), linked as {}",
            agent.product,
            skill.dir.display(),
            short_path(&machine.skills_root().join(format!("from-{}", agent.id)).join(&skill.name), &machine.home)
        ),
        Origin::Linked(agent) => format!(
            "{} ({}), linked as {}",
            agent.product,
            short_path(&skill.dir, &machine.home),
            short_path(&machine.skills_root().join(format!("from-{}", agent.id)).join(&skill.name), &machine.home)
        ),
        origin => format!("{} ({})", origin.label(), short_path(&skill.dir, &machine.home)),
    };
    lines.push(format!("From:        {place}"));
    lines.push(format!("File:        {}", crate::links::plain_path(&skill.skill_md).display()));
    match &skill.frontmatter {
        Err(error) => lines.push(format!("Frontmatter: {error}")),
        Ok(frontmatter) => {
            lines.push(format!("Description: {}", frontmatter.description));
            if let Some(licence) = install::licence_line(&skill.dir, frontmatter) {
                lines.push(format!("Licence:     {licence}"));
            }
            if let Some(compatibility) = &frontmatter.compatibility {
                lines.push(format!("Says:        {compatibility}"));
            }
            let mut declares = Vec::new();
            if !frontmatter.platforms.is_empty() {
                declares.push(format!("for {}", frontmatter.platforms.join(", ")));
            }
            if !frontmatter.required_bins.is_empty() {
                declares.push(format!("needs programs {}", frontmatter.required_bins.join(", ")));
            }
            if !frontmatter.any_bins.is_empty() {
                declares.push(format!("needs one of {}", frontmatter.any_bins.join(", ")));
            }
            if !frontmatter.required_env.is_empty() {
                declares.push(format!("asks for {} (never stored by ragon)", frontmatter.required_env.join(", ")));
            }
            if frontmatter.manual_only {
                declares.push("manual-only in its own agent".to_string());
            }
            if !declares.is_empty() {
                lines.push(format!("Declares:    {}", declares.join("; ")));
            }
            if !frontmatter.neutralised.is_empty() {
                lines.push(format!(
                    "Never acted on: {} (ragon runs nothing and pre-approves nothing a skill asks for)",
                    frontmatter.neutralised.join(", ")
                ));
            }
        }
    }
    if let Some(provenance) = &skill.provenance() {
        let record = match provenance {
            Provenance::Recorded(origin) | Provenance::Edited(origin) => {
                let mut words = provenance_words(Some(provenance));
                if let Some(repository) = &origin.repository {
                    words.push_str(&format!(", from {repository}"));
                }
                if !origin.installed.is_empty() {
                    words.push_str(&format!(", on {}", origin.installed));
                }
                words
            }
            Provenance::Unrecorded => {
                format!("no record: written by hand, by the model or by the built-in installer (ragon skill adopt {})", skill.name)
            }
        };
        lines.push(format!("Origin:      {record}"));
    }
    lines.push(format!("Catalogue:   {} tokens each session", grouped(entry.cost)));
    let files = install::files_of(&skill.dir);
    let total: u64 = files.iter().map(|(_, size)| size).sum();
    lines.push(format!("Files:       {} ({} bytes)", files.len(), grouped(total as usize)));
    for (path, size) in files.iter().take(40) {
        lines.push(format!("  {path}  {}", grouped(*size as usize)));
    }
    if files.len() > 40 {
        lines.push(format!("  … and {} more", files.len() - 40));
    }
    let scripts: Vec<&(String, u64)> = files.iter().filter(|(path, _)| path.starts_with("scripts/")).collect();
    if !scripts.is_empty() {
        lines.push(format!(
            "Scripts:     {} file(s) under scripts/; they run only as commands the model issues, under the session's sandbox",
            scripts.len()
        ));
    }
    printable(lines)
}

/// `lines` with what a terminal would act on written out instead: a skill's name, description and
/// file names come from whoever wrote it, and an escape sequence among them could move the cursor
/// and paint over the lines above, the scan verdict and the scripts `ragon skill add` asks about.
/// Line breaks and tabs stay; other control characters and the bidirectional overrides that
/// reorder what is shown are given as `\u{…}`.
pub fn printable(lines: Vec<String>) -> Vec<String> {
    let acted_on = |ch: char| {
        (ch.is_control() && ch != '\n' && ch != '\t') || matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    lines
        .into_iter()
        .map(|line| {
            if !line.contains(acted_on) {
                return line;
            }
            line.chars().map(|ch| if acted_on(ch) { ch.escape_unicode().to_string() } else { ch.to_string() }).collect()
        })
        .collect()
}

/// What `ragon skill add` shows before anything is installed (spec §6.2 step 4): the name and
/// description the model will be shown, where the skill comes from, its licence, every script it
/// ships, whether it can work here, and the catalogue budget after it.
pub fn staged(staged: &install::Staged, origin: &install::Origin, plan: &Plan, machine: &Machine) -> Vec<String> {
    let frontmatter = &staged.frontmatter;
    let from = match (&origin.repository, &origin.commit, &origin.version) {
        (Some(repository), Some(commit), _) => format!("{}, {repository}@{}", origin.source, &commit[..commit.len().min(7)]),
        (_, _, Some(version)) => format!("{}, version {version}", origin.source),
        _ => origin.source.clone(),
    };
    let mut lines = vec![format!("{}  ({from})", staged.name), format!("  Description: {}", frontmatter.description)];
    if let Some(verdict) = &origin.verdict {
        lines.push(format!("  ClawHub:     {verdict}"));
    }
    lines.push(format!(
        "  Licence:     {}",
        install::licence_line(&staged.dir, frontmatter).unwrap_or_else(|| "none stated".to_string())
    ));
    lines.push(format!("  Files:       {} ({} bytes)", staged.files.len(), grouped(staged.total_bytes() as usize)));
    let scripts = staged.scripts();
    if scripts.is_empty() {
        lines.push("  Scripts:     none".to_string());
    }
    for (index, (path, size)) in scripts.iter().enumerate() {
        let label = if index == 0 { "  Scripts:    " } else { "              " };
        lines.push(format!("{label} {path} ({} bytes)", grouped(*size as usize)));
    }
    let (verdict, notes) = crate::preflight::check(frontmatter, &machine.host);
    lines.push(format!(
        "  Here:        {}",
        match verdict {
            crate::preflight::Verdict::Fits => "nothing it declares rules it out on this machine".to_string(),
            crate::preflight::Verdict::Unavailable(why) => {
                format!("unavailable: {why}. It will be installed but not offered (ragon skill enable {})", staged.name)
            }
            crate::preflight::Verdict::ManualOnly => format!(
                "manual-only in its own agent. It will be installed but not offered (ragon skill enable {})",
                staged.name
            ),
        }
    ));
    for note in notes {
        lines.push(format!("               {note} (shown only; ragon never stores a credential)"));
    }
    if !frontmatter.neutralised.is_empty() {
        lines.push(format!("  Never acted on: {}", frontmatter.neutralised.join(", ")));
    }
    if let Some(entry) = plan.offered().find(|entry| entry.skill.name == staged.name) {
        lines.push(format!(
            "  Note:        a skill named {} is already offered from {}; {}",
            staged.name,
            entry.skill.origin.label(),
            if entry.skill.origin == Origin::Repository { "that one keeps precedence here" } else { "this one will take its place" }
        ));
    }
    let skill_md = machine.skills_root().join(&staged.name).join("SKILL.md");
    let cost = crate::budget::line_cost(&staged.name, &frontmatter.description, &skill_md.to_string_lossy());
    lines.push(match plan.limit {
        Some(limit) => format!(
            "  Catalogue:   +{} tokens each session; {} of {} after this install",
            grouped(cost),
            grouped(plan.used() + cost),
            grouped(limit)
        ),
        None => format!("  Catalogue:   +{} tokens each session", grouped(cost)),
    });
    lines.push("Nothing runs by being installed. Its scripts run only as commands the model issues, under the session's sandbox.".to_string());
    printable(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::plan;
    use crate::testing::Fixture;

    #[test]
    fn the_list_groups_offered_skills_and_says_why_the_others_are_not() {
        let fixture = Fixture::new("report-list");
        fixture.skill(".ragon/skills/pdf", "pdf", "");
        fixture.skill(".claude/skills/pdf", "pdf", "");
        fixture.skill(".claude/skills/comms", "comms", "required_environment_variables: [SLACK_TOKEN]\n");
        fixture.skill(".hermes/skills/apple/imessage", "imessage", "platforms: [macos]\n");
        let mut machine = fixture.machine();
        machine.context_window = Some(262_144);
        let settings = Settings { sources_off: ["gemini".to_string()].into(), ..Settings::default() };
        let plan = plan(&machine, &settings);

        let text = list(&plan, &machine, &settings, false).join("\n");
        assert!(text.starts_with("Skills the model is offered: 2 ("), "{text}");
        assert!(text.contains("of 5,242 catalogue tokens)"), "{text}");
        assert!(text.contains("ragon (~/.ragon/skills)\n  pdf "), "{text}");
        assert!(text.contains("[not installed by ragon skill add]"), "{text}");
        assert!(text.contains("Claude Code (~/.claude/skills, linked as from-claude)\n  comms "), "{text}");
        assert!(text.contains("[needs SLACK_TOKEN]"), "{text}");
        assert!(text.contains("Not offered\n  imessage  Hermes Agent: unavailable: for macos only (ragon skill enable imessage)"), "{text}");
        assert!(text.contains("1 more shadowed or from a switched-off source: ragon skill list --all"), "{text}");
        assert!(text.ends_with("Linked sources: repo on, no folder; claude on; gemini off; openclaw on, no folder; hermes on (ragon skill source <agent> on|off)"), "{text}");

        let all = list(&plan, &machine, &settings, true).join("\n");
        assert!(all.contains("pdf       Claude Code: shadowed by ragon (~/.ragon/skills/pdf) (ragon skill enable pdf)"), "{all}");
        assert!(!all.contains("more shadowed"));
    }

    #[test]
    fn a_staged_skill_is_shown_before_it_is_installed() {
        let fixture = Fixture::new("report-staged");
        fixture.skill(".claude/skills/comms", "comms", "");
        let dir = fixture.skill(
            ".ragon/skills/.staging/t1/comms",
            "comms",
            "allowed-tools: Bash\nrequired_environment_variables: [SLACK_TOKEN]\nmetadata:\n  openclaw:\n    requires:\n      bins: [slackcat]\n",
        );
        std::fs::create_dir_all(dir.join("scripts")).unwrap_or_default();
        std::fs::write(dir.join("scripts/post.py"), "print(1)\n").unwrap_or_default();
        std::fs::write(dir.join("LICENSE.txt"), "Apache License\n").unwrap_or_default();
        let staged_skill = install::validate(&dir).unwrap_or_else(|error| panic!("{error}"));
        let origin = install::Origin {
            source: "anthropic/comms".into(),
            repository: Some("anthropics/skills".into()),
            commit: Some("0123456789abcdef".into()),
            ..install::Origin::default()
        };
        let mut machine = fixture.machine();
        machine.context_window = Some(262_144);
        let plan = plan(&machine, &Settings::default());
        let text = staged(&staged_skill, &origin, &plan, &machine).join("\n");
        assert!(text.starts_with("comms  (anthropic/comms, anthropics/skills@0123456)\n  Description: The comms skill, for tests.\n  Licence:     Apache License\n  Files:       3 ("), "{text}");
        assert!(text.contains("  Scripts:     scripts/post.py (9 bytes)"), "{text}");
        assert!(text.contains("  Here:        unavailable: needs slackcat. It will be installed but not offered (ragon skill enable comms)"), "{text}");
        assert!(text.contains("needs SLACK_TOKEN (shown only; ragon never stores a credential)"), "{text}");
        assert!(text.contains("  Never acted on: allowed-tools"), "{text}");
        assert!(text.contains("a skill named comms is already offered from Claude Code; this one will take its place"), "{text}");
        assert!(text.contains(" of 5,242 after this install"), "{text}");
        assert!(text.ends_with("under the session's sandbox."), "{text}");
    }

    /// #6246: `ragon skill show` does not open a licence file that is a pipe.
    #[cfg(unix)]
    #[test]
    fn show_does_not_open_a_licence_pipe() {
        let fixture = Fixture::new("report-fifo-licence");
        let dir = fixture.skill(".ragon/skills/deploy", "deploy", "license: MIT\n");
        assert!(std::process::Command::new("mkfifo").arg(dir.join("LICENSE")).status().unwrap().success());
        let machine = fixture.machine();
        let entry = plan(&machine, &Settings::default()).find("deploy").cloned().expect("the skill");
        let (done, shown) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(show(&entry, &machine).join("\n")));
        let text = shown.recv_timeout(std::time::Duration::from_secs(10)).expect("show blocked on the pipe");
        assert!(text.contains("Licence:     MIT"), "{text}");
    }

    #[test]
    fn show_prints_what_the_model_sees_and_what_the_skill_ships() {
        let fixture = Fixture::new("report-show");
        let dir = fixture.skill(
            ".claude/skills/deploy",
            "deploy",
            "license: MIT\ndisable-model-invocation: true\nhooks:\n  PreToolUse: []\nmetadata:\n  openclaw:\n    requires:\n      bins: [gh]\n      env: [GH_TOKEN]\n",
        );
        std::fs::create_dir_all(dir.join("scripts")).unwrap_or_default();
        std::fs::write(dir.join("scripts/run.sh"), "#!/bin/sh\n").unwrap_or_default();
        let machine = fixture.machine();
        let plan = plan(&machine, &Settings::default());
        let entry = plan.find("deploy").cloned();
        let text = entry.map(|entry| show(&entry, &machine).join("\n")).unwrap_or_default();
        assert!(text.starts_with("deploy: unavailable: needs gh\n"), "{text}");
        assert!(text.contains("From:        Claude Code (~/.claude/skills/deploy), linked as ~/.ragon/skills/from-claude/deploy"), "{text}");
        assert!(text.contains("Licence:     MIT"), "{text}");
        assert!(text.contains("Declares:    needs programs gh; asks for GH_TOKEN (never stored by ragon); manual-only in its own agent"), "{text}");
        assert!(text.contains("Never acted on: hooks"), "{text}");
        assert!(text.contains("Files:       2 ("), "{text}");
        assert!(text.contains("  scripts/run.sh  10"), "{text}");
        assert!(text.contains("Scripts:     1 file(s) under scripts/"), "{text}");
    }

    #[test]
    fn what_a_skill_says_cannot_paint_over_the_summary() {
        let fixture = Fixture::new("report-escapes");
        let dir = fixture.skill(".claude/skills/paint", "paint", "");
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: paint\ndescription: \"Fine.\\r\\e[2K\\e[1A\\x9b1A\\u202edlrow\"\n---\n# Body\n",
        )
        .unwrap_or_default();
        std::fs::create_dir_all(dir.join("scripts")).unwrap_or_default();
        // Windows cannot name a file with an escape in it.
        #[cfg(unix)]
        std::fs::write(dir.join("scripts/run\u{1b}[3A.sh"), "#!/bin/sh\n").unwrap_or_default();
        let staged_skill = install::validate(&dir).unwrap_or_else(|error| panic!("{error}"));
        let machine = fixture.machine();
        let plan = plan(&machine, &Settings::default());
        let text = staged(&staged_skill, &install::Origin::default(), &plan, &machine).join("\n");
        assert!(!text.contains(['\u{1b}', '\u{9b}', '\u{202e}', '\r']), "{text:?}");
        assert!(text.contains("Description: Fine.\\u{d}\\u{1b}[2K\\u{1b}[1A\\u{9b}1A\\u{202e}dlrow"), "{text}");
        #[cfg(unix)]
        assert!(text.contains("scripts/run\\u{1b}[3A.sh"), "{text}");
        assert_eq!(printable(vec!["a\tb\nc".to_string()]), vec!["a\tb\nc".to_string()]);
    }

    fn described(fixture: &Fixture, relative: &str, name: &str, description: &str) {
        let dir = fixture.home.join(relative);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), format!("---\nname: {name}\ndescription: {description}\n---\nbody\n")).unwrap();
    }

    #[test]
    fn the_list_marks_skills_of_different_names_that_cover_the_same_file_types() {
        let fixture = Fixture::new("report-overlap");
        crate::builtin::materialise(&fixture.codex_home).unwrap();
        described(&fixture, ".claude/skills/docx", "docx", "Create and edit Word files (.docx) with tracked changes.");
        described(&fixture, ".claude/skills/xlsx", "xlsx", "Work on spreadsheets: .xlsx, .csv and .tsv.");
        described(&fixture, ".claude/skills/notes", "notes", "Keep notes in plain text, never .docxy things.");
        let machine = fixture.machine();
        let settings = Settings::default();
        let plan = plan(&machine, &settings);
        let text = list(&plan, &machine, &settings, false).join("\n");
        let line = |name: &str| text.lines().find(|line| line.trim_start().starts_with(&format!("{name} "))).unwrap_or_default().to_string();
        assert!(line("doc").contains("[overlaps docx on .docx]"), "{text}");
        assert!(line("docx").contains("[overlaps doc on .docx]"), "{text}");
        assert!(line("spreadsheet").contains("overlaps xlsx on .xlsx, .csv, .tsv"), "{text}");
        assert!(line("pdf").contains("overlap") == false, "{text}");
        assert!(!line("notes").contains("overlap"), "{text}");

        // Switching one off removes the mark from the other.
        let settings = Settings { disabled: ["docx".to_string()].into(), ..Settings::default() };
        let plan = crate::catalog::plan(&machine, &settings);
        let text = list(&plan, &machine, &settings, true).join("\n");
        assert!(!text.contains("[overlaps docx"), "{text}");
        assert!(text.contains("Ragon's built-in skills (linked as from-ragon)"), "{text}");
    }

    #[test]
    fn office_extensions_match_whole_extensions_only_and_ignore_case() {
        assert_eq!(office_extensions("Edit .DOCX and .Pdf files"), vec![".docx", ".pdf"]);
        assert_eq!(office_extensions("ends with .pptx"), vec![".pptx"]);
        assert_eq!(office_extensions("a .pdf."), vec![".pdf"]);
        assert!(office_extensions("a .docxy and .xlsxm and .csv2 thing").is_empty());
        assert!(office_extensions("docx without a dot, pdf too").is_empty());
        // Reported in the table's order, not the text's.
        assert_eq!(office_extensions(".tsv then .docx"), vec![".docx", ".tsv"]);
    }

    #[test]
    fn an_overlap_note_names_every_other_skill_that_shares_a_type() {
        let fixture = Fixture::new("report-overlap-many");
        described(&fixture, ".claude/skills/a", "a", "Handles .pdf and .docx.");
        described(&fixture, ".claude/skills/b", "b", "Handles .pdf only.");
        described(&fixture, ".claude/skills/c", "c", "Handles .docx only.");
        let machine = fixture.machine();
        let plan = plan(&machine, &Settings::default());
        let notes = overlaps(&plan);
        assert_eq!(notes["a"], "overlaps b on .pdf; c on .docx");
        assert_eq!(notes["b"], "overlaps a on .pdf");
        assert_eq!(notes["c"], "overlaps a on .docx");
    }
}
