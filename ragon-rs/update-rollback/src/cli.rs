//! `ragon-rescue`, and what `ragon update --rollback` asks and prints.

use crate::engine::{Engine, Outcome, Plan};
use crate::{Host, Result};
use std::io::{BufRead, Write};

const USAGE: &str = "usage: ragon-rescue --rollback [--yes [--to=<generation> [--job=<id>]] | --check [--json] | --watchdog=<update>] | --status | --offer | --answer=<id> | --resume | --undo [--yes]";
/// The version that a confirmed rollback goes back to, by the name of its folder.
const TO: &str = "--to=";
/// The Admin job that asked for a rollback and waits for its answer.
const JOB: &str = "--job=";
const ANSWER: &str = "--answer=";
pub(crate) const PREPARED: &str = "Update rollback is prepared. Restart this machine to finish.";

pub struct Io<'a> {
    pub input: &'a mut dyn BufRead,
    pub out: &'a mut dyn Write,
    /// Whether a person can answer.
    pub terminal: bool,
}

/// Run one command and return its exit code: 0 done, 1 refused or returned, 2 wrong usage.
pub fn run<H: Host + ?Sized>(
    args: &[&str],
    engine: &mut Engine<H>,
    asked_by: &str,
    io: &mut Io,
) -> i32 {
    if args == ["--status"] {
        say(io, &engine.status().to_string());
        return 0;
    }
    if args == ["--offer"] {
        say(io, &engine.offer().to_string());
        return 0;
    }
    if let [asked] = args
        && let Some(job) = asked.strip_prefix(ANSWER)
    {
        say(io, &engine.answer(job).to_string());
        return 0;
    }
    if let ["--undo", rest @ ..] = args
        && (rest.is_empty() || rest == ["--yes"])
    {
        let result = undo(engine, !rest.is_empty(), io);
        let code = i32::from(result.is_err());
        say(io, &result.unwrap_or_else(|why| why));
        return code;
    }
    // The watchdog's request has this one form, and nobody to ask.
    let update = match args {
        ["--rollback", request] => request.strip_prefix("--watchdog="),
        _ => None,
    }
    .and_then(|number| number.parse().ok());
    let has = |flag: &str| args.contains(&flag);
    let to = args.iter().find_map(|arg| arg.strip_prefix(TO));
    let job = args.iter().find_map(|arg| arg.strip_prefix(JOB));
    let known = args.iter().all(|arg| {
        arg.starts_with(TO)
            || arg.starts_with(JOB)
            || matches!(
                *arg,
                "--rollback" | "--resume" | "--yes" | "--check" | "--json"
            )
    });
    let valid = known
        && has("--rollback") != has("--resume")
        && !(has("--resume") && args.len() > 1)
        && !(has("--check") && has("--yes"))
        && (has("--check") || !has("--json"))
        && (to.is_none() || has("--yes"))
        && job.is_none_or(|job| to.is_some() && is_job(job));
    if !valid && update.is_none() {
        say(io, USAGE);
        return 2;
    }
    if has("--check") {
        return check(engine, has("--json"), io);
    }
    let result = if has("--resume") {
        engine.resume()
    } else if let Some(update) = update {
        engine.rollback_for_watchdog(update)
    } else {
        let asked_by = job.map_or_else(|| asked_by.into(), by_job);
        rollback(engine, has("--yes"), to, &asked_by, io)
    };
    let kept = job.map_or(Ok(()), |job| engine.keep_answer(job, &result));
    let (line, code) = told(result);
    if let Err(why) = kept {
        say(io, &why);
    }
    say(io, &line);
    code
}

/// What [`crate::Record::asked_by`] says of a rollback that this Admin job asked for.
pub(crate) fn by_job(job: &str) -> String {
    format!("Admin job {job}")
}

fn is_job(job: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    (1..=64).contains(&job.len()) && job.bytes().all(plain)
}

/// The line for a person, and the exit code.
pub(crate) fn told(result: Result<Outcome>) -> (String, i32) {
    match result {
        Ok(Outcome::Nothing) => ("Nothing was unfinished.".into(), 0),
        Ok(Outcome::Restart) => (PREPARED.into(), 0),
        Ok(Outcome::Adopted) => ("Done: update rollback is set up.".into(), 0),
        Ok(Outcome::Kept(why)) => (format!("{why}."), 1),
        Ok(Outcome::Done) => ("Done: the previous version is installed.".into(), 0),
        Ok(Outcome::Returned(why)) => (
            format!("Went back to the version that was installed: {why}."),
            1,
        ),
        Ok(Outcome::Unhealthy(why)) => {
            (format!("The previous version is installed, but {why}."), 1)
        }
        Err(why) => (why, 1),
    }
}

fn rollback<H: Host + ?Sized>(
    engine: &mut Engine<H>,
    yes: bool,
    to: Option<&str>,
    asked_by: &str,
    io: &mut Io,
) -> Result<Outcome> {
    let plan = engine.plan()?;
    if to.is_some_and(|to| to != plan.previous.id) {
        return Err(format!(
            "The kept version is no longer the confirmed one: it is {} now. Nothing was changed.",
            plan.previous.version
        ));
    }
    if !yes {
        if !io.terminal {
            return Err("There is no terminal to ask on. Add --yes to go back without the question. Nothing was changed.".into());
        }
        describe(&plan, io);
        let question = format!("Go back to version {}? [y/N] ", plan.previous.version);
        if !agreed(io, &question) {
            return Err("Nothing was changed.".into());
        }
    }
    engine.rollback(&plan, asked_by)
}

fn undo<H: Host + ?Sized>(engine: &mut Engine<H>, yes: bool, io: &mut Io) -> Result<String> {
    if !yes {
        if !io.terminal {
            return Err("There is no terminal to ask on. Add --yes to take the set-up back without the question. Nothing was changed.".into());
        }
        say(
            io,
            "This is for removing Ragon: every kept version is deleted, and the programs at the old paths are again those of the day of the set-up.",
        );
        if !agreed(io, "Take the set-up of update rollback back? [y/N] ") {
            return Err("Nothing was changed.".into());
        }
    }
    engine.undo()?;
    Ok("Done: update rollback is no longer set up. Remove Ragon now, or install it again.".into())
}

fn check<H: Host + ?Sized>(engine: &Engine<H>, json: bool, io: &mut Io) -> i32 {
    let plan = engine.plan();
    if json {
        let value = match &plan {
            Ok(plan) => serde_json::json!({
                "possible": true,
                "installed": plan.installed.version,
                "previous": plan.previous.version,
                "stops": plan.services,
                "model_loads": plan.model_loads,
                "needs_administrator": plan.needs_administrator,
            }),
            Err(why) => serde_json::json!({ "possible": false, "reason": why }),
        };
        say(io, &value.to_string());
    } else {
        match &plan {
            Ok(plan) => describe(plan, io),
            Err(why) => say(io, why),
        }
    }
    i32::from(plan.is_err())
}

fn describe(plan: &Plan, io: &mut Io) {
    let stops = if plan.services.is_empty() {
        "nothing".into()
    } else {
        plan.services.join(", ")
    };
    say(
        io,
        &format!(
            "Installed: {}. Previous: {}.",
            plan.installed.version, plan.previous.version
        ),
    );
    say(
        io,
        &format!(
            "Stops: {stops}. The model {} load.",
            if plan.model_loads { "will" } else { "will not" }
        ),
    );
    if plan.needs_administrator {
        say(io, "Administrator rights are needed.");
    }
    say(io, "Your data and accounts are not rolled back.");
}

pub(crate) fn say(io: &mut Io, line: &str) {
    let _ = writeln!(io.out, "{line}");
}

/// Ask `question`; every answer but yes is no.
pub(crate) fn agreed(io: &mut Io, question: &str) -> bool {
    let _ = write!(io.out, "{question}");
    let _ = io.out.flush();
    let mut answer = String::new();
    let _ = io.input.read_line(&mut answer);
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}
