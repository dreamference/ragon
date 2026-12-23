//! Command-line argument parsing for `ragon automations`.
//!
//! Every command rejects unknown flags, missing option values and extra positional arguments with
//! exit code 2 (`AGENTS.md`).

use ragon_automations::{CatchUpPolicy, NotifyPolicy, Placement, RunMode};

pub const USAGE: &str = "\
Usage: ragon automations <command> [options]

Commands:
  list [--json]
      List automations (active, paused, invalid, foreign) and their next due times.
  show <id> [--json]
      Show an automation's definition, sidecar settings, next runs and recent history.
  add --name <name> --rrule <rrule> --cwd <dir> [--cwd <dir> ...]
      [--worktree | --local] [--model <id>] [--effort <level>]
      (--prompt-file <path> | --prompt <text>) [--id <id>] [--paused]
      [--on <node|computer>] [--node <node>] [--notify <findings|always|never>]
      [--catch-up <once|skip>] [--catch-up-hours <hours>]
      [--max-minutes <1..90>] [--json]
      Create a standalone scheduled automation. With `automations_wave2` on, `--on` is
      required: node = a node the primary chooses, computer = this one, while it is awake.
  edit <id>
      Open the automation's TOML in $VISUAL / $EDITOR and validate on close.
  pause <id> [--json]
      Pause an automation.
  resume <id> [--json]
      Resume a paused automation (without catching up missed times).
  run <id> [--json]
      Trigger an immediate run of an automation.
  rm <id> [--json]
      Move an automation and its sidecar to ~/.ragon/automations-trash/ (kept 30 days).
  import [--from <codex-home>] [--json]
      Import automations from ~/.codex/automations as PAUSED without touching originals.
  doctor [--json]
      Report the age of the scheduler's last tick, invalid files, requirements and blockers.
  enable [--dry-run]
      Keep the scheduler loop running on a machine with no `ragon web`: a systemd user unit on
      Linux, a LaunchAgent on a Mac. Off unless `automations_wave2 = true` under [features].
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    List { json: bool },
    Show { id: String, json: bool },
    Add(AddArgs),
    Edit { id: String },
    Pause { id: String, json: bool },
    Resume { id: String, json: bool },
    Run { id: String, json: bool },
    Rm { id: String, json: bool },
    Import { from: Option<String>, json: bool },
    Doctor { json: bool },
    Enable { dry_run: bool },
    Serve,
    RunOne { args: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddArgs {
    pub id: Option<String>,
    pub name: String,
    pub rrule: String,
    pub cwds: Vec<String>,
    pub run_in: RunMode,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub prompt: PromptSource,
    pub paused: bool,
    pub node: Option<String>,
    /// The answer to "node or own computer"; `add` requires it while `automations_wave2` is on.
    pub placement: Option<Placement>,
    pub notify: Option<NotifyPolicy>,
    pub catch_up: Option<CatchUpPolicy>,
    pub catch_up_hours: Option<u32>,
    pub max_minutes: Option<u32>,
    pub json: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptSource {
    Inline(String),
    File(String),
}

pub fn parse(args: &[String]) -> Result<Command, String> {
    let Some((sub, rest)) = args.split_first() else {
        return Err(USAGE.to_string());
    };
    if matches!(sub.as_str(), "help" | "--help" | "-h") {
        if rest.is_empty() {
            return Ok(Command::Help);
        }
        return Err(format!("ragon automations: unexpected argument `{}`\n\n{USAGE}", rest[0]));
    }
    if rest.iter().any(|arg| matches!(arg.as_str(), "--help" | "-h")) && sub != "run-one" {
        return Ok(Command::Help);
    }
    match sub.as_str() {
        "list" => {
            let json = parse_json_only("list", rest)?;
            Ok(Command::List { json })
        }
        "doctor" => {
            let json = parse_json_only("doctor", rest)?;
            Ok(Command::Doctor { json })
        }
        "show" => {
            let (id, json) = parse_id_and_json("show", rest)?;
            Ok(Command::Show { id, json })
        }
        "pause" => {
            let (id, json) = parse_id_and_json("pause", rest)?;
            Ok(Command::Pause { id, json })
        }
        "resume" => {
            let (id, json) = parse_id_and_json("resume", rest)?;
            Ok(Command::Resume { id, json })
        }
        "run" => {
            let (id, json) = parse_id_and_json("run", rest)?;
            Ok(Command::Run { id, json })
        }
        "rm" => {
            let (id, json) = parse_id_and_json("rm", rest)?;
            Ok(Command::Rm { id, json })
        }
        "edit" => {
            let id = parse_single_id("edit", rest)?;
            Ok(Command::Edit { id })
        }
        "import" => parse_import(rest),
        "add" => parse_add(rest).map(Command::Add),
        "enable" => match rest {
            [] => Ok(Command::Enable { dry_run: false }),
            [flag] if flag == "--dry-run" => Ok(Command::Enable { dry_run: true }),
            [extra, ..] => Err(format!("ragon automations enable: unexpected argument `{extra}`")),
        },
        "serve" => {
            if let Some(extra) = rest.first() {
                return Err(format!("ragon automations serve: unexpected argument `{extra}`"));
            }
            Ok(Command::Serve)
        }
        "run-one" => {
            if rest.is_empty() {
                return Err("Usage: ragon automations run-one <run-id>".to_string());
            }
            Ok(Command::RunOne { args: rest.to_vec() })
        }
        other => Err(format!("ragon automations: unknown command `{other}`\n\n{USAGE}")),
    }
}

fn parse_json_only(cmd: &str, rest: &[String]) -> Result<bool, String> {
    let mut json = false;
    for arg in rest {
        if arg == "--json" {
            json = true;
        } else {
            return Err(format!("ragon automations {cmd}: unexpected argument `{arg}`"));
        }
    }
    Ok(json)
}

fn parse_single_id(cmd: &str, rest: &[String]) -> Result<String, String> {
    let mut id: Option<String> = None;
    for arg in rest {
        if arg.starts_with('-') {
            return Err(format!("ragon automations {cmd}: unexpected argument `{arg}`"));
        }
        if id.is_some() {
            return Err(format!("ragon automations {cmd}: unexpected argument `{arg}`"));
        }
        id = Some(arg.clone());
    }
    id.ok_or_else(|| format!("Usage: ragon automations {cmd} <id>"))
}

fn parse_id_and_json(cmd: &str, rest: &[String]) -> Result<(String, bool), String> {
    let mut id: Option<String> = None;
    let mut json = false;
    for arg in rest {
        if arg == "--json" {
            json = true;
        } else if arg.starts_with('-') {
            return Err(format!("ragon automations {cmd}: unexpected argument `{arg}`"));
        } else if id.is_none() {
            id = Some(arg.clone());
        } else {
            return Err(format!("ragon automations {cmd}: unexpected argument `{arg}`"));
        }
    }
    let id = id.ok_or_else(|| format!("Usage: ragon automations {cmd} <id> [--json]"))?;
    Ok((id, json))
}

fn parse_import(rest: &[String]) -> Result<Command, String> {
    let mut from: Option<String> = None;
    let mut json = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--from" => {
                if from.is_some() {
                    return Err("ragon automations import: `--from` given more than once".to_string());
                }
                let val = it
                    .next()
                    .ok_or_else(|| "ragon automations import: `--from` needs a directory".to_string())?;
                if val.trim().is_empty() {
                    return Err("ragon automations import: `--from` directory must not be empty".to_string());
                }
                from = Some(val.clone());
            }
            other => return Err(format!("ragon automations import: unexpected argument `{other}`")),
        }
    }
    Ok(Command::Import { from, json })
}

fn parse_add(rest: &[String]) -> Result<AddArgs, String> {
    let mut id: Option<String> = None;
    let mut name: Option<String> = None;
    let mut rrule: Option<String> = None;
    let mut cwds: Vec<String> = Vec::new();
    let mut worktree_flag = false;
    let mut local_flag = false;
    let mut model: Option<String> = None;
    let mut effort: Option<String> = None;
    let mut prompt_inline: Option<String> = None;
    let mut prompt_file: Option<String> = None;
    let mut paused = false;
    let mut node: Option<String> = None;
    let mut on: Option<String> = None;
    let mut notify: Option<NotifyPolicy> = None;
    let mut catch_up: Option<CatchUpPolicy> = None;
    let mut catch_up_hours: Option<u32> = None;
    let mut max_minutes: Option<u32> = None;
    let mut json = false;

    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        let mut take_once = |slot: &mut Option<String>, flag: &str| -> Result<(), String> {
            if slot.is_some() {
                return Err(format!("ragon automations add: `{flag}` given more than once"));
            }
            let val = it
                .next()
                .ok_or_else(|| format!("ragon automations add: `{flag}` needs a value"))?;
            *slot = Some(val.clone());
            Ok(())
        };
        match arg.as_str() {
            "--id" => take_once(&mut id, "--id")?,
            "--name" => take_once(&mut name, "--name")?,
            "--rrule" => take_once(&mut rrule, "--rrule")?,
            "--cwd" => {
                let val = it
                    .next()
                    .ok_or_else(|| "ragon automations add: `--cwd` needs a directory".to_string())?;
                cwds.push(val.clone());
            }
            "--worktree" => worktree_flag = true,
            "--local" => local_flag = true,
            "--model" => take_once(&mut model, "--model")?,
            "--effort" | "--reasoning-effort" => take_once(&mut effort, arg)?,
            "--prompt" => take_once(&mut prompt_inline, "--prompt")?,
            "--prompt-file" => take_once(&mut prompt_file, "--prompt-file")?,
            "--paused" => paused = true,
            "--node" => take_once(&mut node, "--node")?,
            "--on" => take_once(&mut on, "--on")?,
            "--notify" => {
                if notify.is_some() {
                    return Err("ragon automations add: `--notify` given more than once".to_string());
                }
                let raw = it
                    .next()
                    .ok_or_else(|| "ragon automations add: `--notify` needs a value".to_string())?;
                notify = Some(match raw.as_str() {
                    "findings" => NotifyPolicy::Findings,
                    "always" => NotifyPolicy::Always,
                    "never" => NotifyPolicy::Never,
                    other => {
                        return Err(format!(
                            "ragon automations add: `--notify` must be findings, always or never (got `{other}`)"
                        ));
                    }
                });
            }
            "--catch-up" => {
                if catch_up.is_some() {
                    return Err("ragon automations add: `--catch-up` given more than once".to_string());
                }
                let raw = it
                    .next()
                    .ok_or_else(|| "ragon automations add: `--catch-up` needs a value".to_string())?;
                catch_up = Some(match raw.as_str() {
                    "once" => CatchUpPolicy::Once,
                    "skip" => CatchUpPolicy::Skip,
                    other => {
                        return Err(format!(
                            "ragon automations add: `--catch-up` must be once or skip (got `{other}`)"
                        ));
                    }
                });
            }
            "--catch-up-hours" => {
                if catch_up_hours.is_some() {
                    return Err("ragon automations add: `--catch-up-hours` given more than once".to_string());
                }
                let raw = it
                    .next()
                    .ok_or_else(|| "ragon automations add: `--catch-up-hours` needs a number".to_string())?;
                let parsed = raw
                    .parse::<u32>()
                    .map_err(|_| format!("ragon automations add: `--catch-up-hours` needs a non-negative integer (got `{raw}`)"))?;
                catch_up_hours = Some(parsed);
            }
            "--max-minutes" => {
                if max_minutes.is_some() {
                    return Err("ragon automations add: `--max-minutes` given more than once".to_string());
                }
                let raw = it
                    .next()
                    .ok_or_else(|| "ragon automations add: `--max-minutes` needs a number".to_string())?;
                let parsed = raw
                    .parse::<u32>()
                    .map_err(|_| format!("ragon automations add: `--max-minutes` needs an integer 1..=90 (got `{raw}`)"))?;
                max_minutes = Some(parsed);
            }
            "--json" => json = true,
            other => return Err(format!("ragon automations add: unexpected argument `{other}`")),
        }
    }

    if worktree_flag && local_flag {
        return Err("ragon automations add: `--worktree` and `--local` cannot be used together".to_string());
    }
    if prompt_inline.is_some() && prompt_file.is_some() {
        return Err("ragon automations add: pass either `--prompt` or `--prompt-file`, not both".to_string());
    }
    let name = name.ok_or_else(|| "ragon automations add: `--name` is required".to_string())?;
    let rrule = rrule.ok_or_else(|| "ragon automations add: `--rrule` is required".to_string())?;
    if cwds.is_empty() {
        return Err("ragon automations add: at least one `--cwd <dir>` is required".to_string());
    }
    let prompt = match (prompt_inline, prompt_file) {
        (Some(text), None) => PromptSource::Inline(text),
        (None, Some(path)) => PromptSource::File(path),
        (None, None) => {
            return Err("ragon automations add: `--prompt-file <path>` (or `--prompt <text>`) is required".to_string());
        }
        (Some(_), Some(_)) => unreachable!(),
    };
    let placement = on
        .map(|text| {
            Placement::parse(&text)
                .ok_or_else(|| format!("ragon automations add: `--on` must be node or computer (got `{text}`)"))
        })
        .transpose()?;
    let run_in = if local_flag { RunMode::Local } else { RunMode::Worktree };

    Ok(AddArgs {
        id,
        name,
        rrule,
        cwds,
        run_in,
        model,
        effort,
        prompt,
        paused,
        node,
        placement,
        notify,
        catch_up,
        catch_up_hours,
        max_minutes,
        json,
    })
}
