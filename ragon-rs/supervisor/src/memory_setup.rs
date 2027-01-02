//! `ragon server memory`: the Windows node's graphics memory and page file for the Advisor, set by
//! Ragon itself with one question and one restart (tracker #4440). This file decides, asks, keeps the
//! order and checks afterwards, and runs on every system; `memory_setup_windows.rs` reads the computer
//! and changes it.
//!
//! The page file's size follows the engine's own rule (`memory_guard.hpp`): what a half plans, the
//! reserve and the spare, less what the computer has without a page file, in whole GiB. The numbers are
//! in `ragon-rs/vectors/advisor/windows-node-memory.json`, which a test holds to the planner and to the
//! answers the engine writes. The engine stops at the graphics memory before it can name a size, so here
//! the rule is asked with the memory Windows will have after the change.
//!
//! A value that could not be read refuses, before anything is changed.

use crate::json::{self, Value};

const RULE: &str = include_str!("../../vectors/advisor/windows-node-memory.json");
/// Free space on the system drive that the new page file must leave.
const FREE_AFTER_MIB: u64 = 20 * 1024;
/// A page file may show slightly less than its configured size.
const PAGE_FILE_SLACK_MIB: u64 = 256;
/// The smallest computer whose graphics memory can be 96 GB and leave Windows enough, less what the
/// firmware keeps for itself.
const SMALLEST_MIB: u64 = 120 * 1024;

pub const USAGE: &str = "usage: server memory [--plan [--readings FILE] | --set-and-restart]";

/// Nothing to change, or the restart is on its way.
pub const DONE: i32 = 0;
pub const FAILED: i32 = 1;
/// Something would change, and nobody said yes.
pub const NOT_YET: i32 = 3;
/// Something is missing that Ragon cannot set here.
pub const REFUSED: i32 = 4;

/// What a half needs, in MiB.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    /// The larger half: a computer may be given either.
    pub planned: u64,
    pub graphics: u64,
    pub graphics_floor: u64,
    pub reserve: u64,
    pub spare: u64,
}

impl Rule {
    pub fn read() -> Result<Rule, String> {
        let all = json::parse(RULE)?;
        let number = |key: &str| all.get(key).and_then(Value::as_u64).ok_or(format!("no {key}"));
        let planned = all.get("planned_mib").and_then(Value::as_array).and_then(|halves| halves.iter().filter_map(Value::as_u64).max());
        Ok(Rule {
            planned: planned.ok_or("no planned_mib")?,
            graphics: number("graphics_mib")?,
            graphics_floor: number("graphics_floor_mib")?,
            reserve: number("reserve_mib")?,
            spare: number("spare_mib")?,
        })
    }

    /// The page file a half of `planned` MiB needs where Windows could commit `left` MiB without one.
    pub fn page_file(&self, planned: u64, left: i64) -> u64 {
        let wanted = (planned + self.reserve + self.spare) as i64 - left;
        (wanted.max(0) as u64).div_ceil(1024) * 1024
    }
}

/// What was read on this computer, sizes in MiB. `None` was not read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Readings {
    pub administrator: Option<bool>,
    pub graphics_chip: Option<bool>,
    /// The graphics memory Windows reports: up to 256 MiB less than what is set.
    pub dedicated: Option<u64>,
    pub physical: Option<u64>,
    pub commit_used: Option<u64>,
    pub page_file_active: Option<u64>,
    /// Windows' own setting, an entry a line (`C:\pagefile.sys 4096 4096`).
    pub page_files: Option<Vec<String>>,
    /// The option set now, and the options there are, from the graphics driver's interface.
    pub graphics: Option<(u64, Vec<u64>)>,
    pub system_drive: Option<String>,
    pub free: Option<u64>,
    pub encryption_on: Option<bool>,
    pub restart_pending: Option<bool>,
}

impl Readings {
    /// The readings of a file, for `--plan --readings FILE`.
    pub fn parse(text: &str) -> Result<Readings, String> {
        Ok(Readings::of(&json::parse(text)?))
    }

    pub fn of(all: &Value) -> Readings {
        let number = |key: &str| all.get(key).and_then(Value::as_u64);
        let truth = |key: &str| match all.get(key) {
            Some(Value::Bool(value)) => Some(*value),
            _ => None,
        };
        let numbers = |key: &str| all.get(key).and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_u64).collect());
        Readings {
            administrator: truth("administrator"),
            graphics_chip: truth("graphics_chip"),
            dedicated: number("dedicated_mib"),
            physical: number("physical_mib"),
            commit_used: number("commit_used_mib"),
            page_file_active: number("page_file_active_mib"),
            page_files: all.get("page_files").and_then(strings),
            graphics: number("graphics_mib").zip(numbers("graphics_options_mib")),
            system_drive: all.get("system_drive").and_then(Value::as_str).map(String::from),
            free: number("free_mib"),
            encryption_on: truth("encryption_on"),
            restart_pending: truth("restart_pending"),
        }
    }
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value.as_array()?.iter().map(|item| item.as_str().map(String::from)).collect()
}

/// One entry of Windows' page file setting. Without sizes, or with 0, Windows manages the size.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PageFile {
    drive: char,
    least: u64,
    most: u64,
}

impl PageFile {
    fn parse(entry: &str) -> Option<PageFile> {
        let (path, sizes) = match entry.to_ascii_lowercase().find("pagefile.sys") {
            Some(at) => entry.split_at(at + "pagefile.sys".len()),
            None => return None,
        };
        let drive = path.chars().next()?;
        if !path.get(1..).is_some_and(|suffix| suffix.eq_ignore_ascii_case(r":\pagefile.sys")) {
            return None;
        }
        let sizes: Vec<u64> = sizes.split_whitespace().map(|size| size.parse().ok()).collect::<Option<_>>()?;
        match sizes[..] {
            [] => Some(PageFile { drive: drive.to_ascii_uppercase(), least: 0, most: 0 }),
            [least, most] if most >= least => Some(PageFile { drive: drive.to_ascii_uppercase(), least, most }),
            _ => None,
        }
    }

    fn fixed(&self) -> bool {
        self.least > 0 && self.least == self.most
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// The option now and the one wanted.
    pub graphics: Option<(u64, u64)>,
    pub page: Option<PageChange>,
    /// What each value must be after the restart.
    pub wanted: Wanted,
    pub windows_waits: bool,
    /// BitLocker could not be read: only an administrator can, so this is a plan to show, never one to carry out.
    pub encryption_unread: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageChange {
    pub old: Vec<String>,
    pub old_active: u64,
    pub new: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub graphics_floor: u64,
    /// All page files together, and the one on the system drive.
    pub page_total: u64,
    pub page_system: u64,
    pub planned: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Right,
    Change(Change),
    Refused(Vec<String>),
}

/// What `ragon-graphics-memory.exe read` prints: `present_mib N` once, then `option_mib N` for each size
/// that can be chosen. Anything else is no answer.
pub fn graphics_options(said: &str) -> Option<(u64, Vec<u64>)> {
    let mut present = None;
    let mut options = Vec::new();
    for line in said.lines() {
        let (name, size) = line.trim().split_once(' ')?;
        let size = size.parse().ok()?;
        match name {
            "present_mib" if present.is_none() => present = Some(size),
            "option_mib" => options.push(size),
            _ => return None,
        }
    }
    Some((present?, options)).filter(|(_, options)| !options.is_empty())
}

fn by_hand(rule: &Rule) -> String {
    format!(
        "choose {} under Variable Graphics Memory in AMD Software: Adrenalin Edition, let Windows restart, then run this again",
        gb(rule.graphics)
    )
}

fn gb(mib: u64) -> String {
    let tenths = (mib * 10).div_ceil(1024);
    if tenths.is_multiple_of(10) { format!("{} GB", tenths / 10) } else { format!("{}.{} GB", tenths / 10, tenths % 10) }
}

/// What to change here. `before` is what an earlier run set, if one did.
pub fn decide(r: &Readings, rule: &Rule, before: Option<&Wanted>) -> Decision {
    let mut why: Vec<String> = Vec::new();
    match r.graphics_chip {
        Some(true) => {}
        Some(false) => return Decision::Refused(vec!["no supported graphics chip (AMD Ryzen AI Max+ 395 with Radeon 8060S) is in this PC".into()]),
        None => return Decision::Refused(vec!["the graphics chip could not be read".into()]),
    }
    let (Some(dedicated), Some(physical), Some(used), Some(active)) = (r.dedicated, r.physical, r.commit_used, r.page_file_active) else {
        return Decision::Refused(vec!["this PC's memory could not be read".into()]);
    };
    if dedicated + physical < SMALLEST_MIB {
        let all = (dedicated + physical).div_ceil(8 * 1024) * 8;
        return Decision::Refused(vec![format!(
            "this PC has {all} GB of memory in all, and {} for graphics needs a PC with 128 GB. The node itself works without it",
            gb(rule.graphics)
        )]);
    }

    let graphics = if dedicated >= rule.graphics_floor {
        None
    } else {
        match &r.graphics {
            None => {
                why.push(format!(
                    "the graphics memory is {} and must be {}. Ragon cannot set it on this PC: {}",
                    gb(dedicated),
                    gb(rule.graphics),
                    by_hand(rule)
                ));
                None
            }
            Some((have, options)) => {
                let offered = |size: u64| options.iter().filter(|option| **option == size).count() == 1;
                if !offered(rule.graphics) {
                    why.push(format!("the graphics driver does not offer {} of graphics memory", gb(rule.graphics)));
                } else if !offered(*have) {
                    why.push(format!("the graphics driver does not offer the {} set now, so there would be no way back: the way back must be there first", gb(*have)));
                }
                Some((*have, rule.graphics))
            }
        }
    };
    let physical_after = physical as i64 + graphics.map_or(0, |(have, want)| have as i64 - want as i64);
    let needed = rule.page_file(rule.planned, physical_after - used as i64);

    let (Some(lines), Some(system)) = (&r.page_files, r.system_drive.as_deref().and_then(|drive| drive.chars().next())) else {
        why.push("the page file's setting could not be read".into());
        return Decision::Refused(why);
    };
    let system = system.to_ascii_uppercase();
    let Some(files) = lines.iter().map(|line| PageFile::parse(line)).collect::<Option<Vec<_>>>() else {
        why.push(format!("the page file's setting is not understood: {}", lines.join(", ")));
        return Decision::Refused(why);
    };
    // `?:` stands for a drive of Windows' own choice: that entry is replaced like the system drive's.
    let elsewhere = |file: &PageFile| file.drive != system && file.drive != '?';
    let others: u64 = files.iter().filter(|file| elsewhere(file)).map(|file| file.least).sum();
    let own = files.iter().find(|file| file.drive == system).filter(|file| file.fixed()).map_or(0, |file| file.least);
    // What an earlier run set stays right when only other programs' memory has changed since.
    let kept = before.is_some_and(|before| before.planned == rule.planned && before.page_system == own && before.page_total <= own + others);
    let enough = own > 0 && (own + others >= needed || kept);
    let size = if enough { own } else { needed.saturating_sub(others).max(1024) };
    let wanted = Wanted { graphics_floor: rule.graphics_floor, page_total: size + others, page_system: size, planned: rule.planned };
    let page = (!enough).then(|| {
        let mut new: Vec<String> = lines.iter().zip(&files).filter(|(_, file)| elsewhere(file)).map(|(line, _)| line.clone()).collect();
        new.insert(0, format!(r"{system}:\pagefile.sys {size} {size}"));
        PageChange { old: lines.clone(), old_active: active, new }
    });
    let in_use = active + PAGE_FILE_SLACK_MIB >= wanted.page_total;
    if why.is_empty() && graphics.is_none() && enough && in_use {
        return Decision::Right;
    }

    if page.is_some() {
        // The present file's room is free again once it is replaced; on two drives nobody says how much.
        let freed = if files.iter().any(elsewhere) { 0 } else { active };
        match r.free {
            None => why.push(format!("the free space on {system}: could not be read")),
            Some(free) if free + freed < size + FREE_AFTER_MIB => why.push(format!(
                "drive {system}: has too little free space: the page file needs {size} MB and {FREE_AFTER_MIB} MB must stay free, but only {} MB are there",
                free + freed
            )),
            Some(_) => {}
        }
    }
    match r.encryption_on {
        Some(false) => {}
        Some(true) => why.push(
            "BitLocker protection is on for the system drive, so the PC could stop at a question for the recovery key when it starts. \
             Have the key at hand and suspend the protection first"
                .into(),
        ),
        // Without rights nothing is changed, and the same reading is made again with them.
        None if r.administrator != Some(true) => {}
        None => why.push("whether the system drive is encrypted could not be read".into()),
    }
    if r.restart_pending.is_none() {
        why.push("whether Windows waits for a restart could not be read".into());
    }
    if !why.is_empty() {
        if r.administrator != Some(true) {
            why.insert(0, NEEDS_ADMIN.into());
        }
        return Decision::Refused(why);
    }
    Decision::Change(Change {
        graphics,
        page,
        wanted,
        windows_waits: r.restart_pending == Some(true),
        encryption_unread: r.encryption_on.is_none(),
    })
}

/// What will change, a line each: what the person says yes to.
pub fn question(change: &Change) -> Vec<String> {
    let mut lines = vec!["Ragon sets this PC's memory for the Advisor:".to_string()];
    if let Some((have, want)) = change.graphics {
        lines.push(format!("  graphics memory: {} now, {} after. Windows and its programs keep the rest.", gb(have), gb(want)));
    }
    match &change.page {
        Some(page) => {
            let fixed = page.old.iter().filter_map(|line| PageFile::parse(line)).any(|file| file.fixed());
            let how = if fixed { "set by hand" } else { "managed by Windows" };
            let (size, others) = (change.wanted.page_system, change.wanted.page_total - change.wanted.page_system);
            let stays = if others > 0 { format!(" on the system drive. The {others} MB on another drive stay") } else { String::new() };
            lines.push(format!("  page file: {} MB now ({how}), a fixed {size} MB after{stays}.", page.old_active));
        }
        None if change.graphics.is_none() => lines.push(format!("  page file: {} MB is set already and waits for the restart.", change.wanted.page_total)),
        None => {}
    }
    lines.push("  Then Windows restarts once. Open programs are closed: save your work first.".into());
    if change.windows_waits {
        lines.push("  Windows also waits for a restart of its own: this one completes it, and can take longer.".into());
    }
    if change.encryption_unread {
        lines.push("  Whether BitLocker protects the system drive, only an administrator can read: it is checked before anything is changed.".into());
    }
    lines
}

/// The computer, as [`run`] uses it.
pub trait Computer {
    fn read(&mut self) -> Readings;
    /// The record of an earlier run; `Ok(None)` where there is none.
    fn record(&mut self) -> Result<Option<String>, String>;
    /// Writes the record, or removes it for `None`.
    fn write_record(&mut self, text: Option<&str>) -> Result<(), String>;
    fn set_page_files(&mut self, lines: &[String]) -> Result<(), String>;
    /// Sets the graphics driver's option of this size. The driver restarts the computer at once.
    fn set_graphics(&mut self, mib: u64) -> Result<(), String>;
    fn restart(&mut self) -> Result<(), String>;
    /// The old values are back and the node is gone: what only the way back needed may go too.
    fn tidy(&mut self) {}
    /// The answer to the question; `None` where nobody can be asked.
    fn ask(&mut self, question: &str) -> Option<String>;
    fn say(&mut self, line: &str);
    fn now(&self) -> String;
}

/// The record: the values from before the first change, for the way back, and what was set last.
fn record_text(earlier: Option<&str>, readings: &Readings, change: &Change, now: &str) -> Result<String, String> {
    let numbers = |value: Option<u64>| value.map_or(Value::Null, |value| Value::Number(value as f64));
    let mut all = match earlier {
        Some(text) => json::parse(text)?,
        None => Value::Object(vec![(
            "before".into(),
            Value::Object(vec![
                ("date".into(), Value::str(now)),
                ("graphics_option_mib".into(), numbers(readings.graphics.as_ref().map(|graphics| graphics.0))),
                ("graphics_reported_mib".into(), numbers(readings.dedicated)),
                ("page_files".into(), Value::Array(readings.page_files.iter().flatten().map(Value::str).collect())),
                ("page_file_active_mib".into(), numbers(readings.page_file_active)),
            ]),
        )]),
    };
    if all.get("before").and_then(|before| before.get("page_files")).and_then(strings).is_none() {
        return Err("it does not hold the old values".into());
    }
    let wanted = &change.wanted;
    // What Ragon itself has set, for the way back: also what an earlier run did and this one leaves.
    let earlier = |key: &str| all.get("set").and_then(|set| set.get(key)).cloned().unwrap_or(Value::Null);
    let graphics = change.graphics.map_or_else(|| earlier("graphics_option_mib"), |(_, want)| numbers(Some(want)));
    let page_files = change.page.as_ref().map_or_else(|| earlier("page_files"), |page| Value::Array(page.new.iter().map(Value::str).collect()));
    if let Some(before) = all.get("before") {
        let mut before = before.clone();
        if let Some((have, _)) = change.graphics
            && earlier("graphics_option_mib").is_null()
        {
            before.set("graphics_option_mib", numbers(Some(have)));
            before.set("graphics_reported_mib", numbers(readings.dedicated));
        }
        if let Some(page) = &change.page
            && earlier("page_files").is_null()
        {
            before.set("page_files", Value::Array(page.old.iter().map(Value::str).collect()));
            before.set("page_file_active_mib", numbers(Some(page.old_active)));
        }
        all.set("before", before);
    }
    all.set(
        "set",
        Value::Object(vec![
            ("date".into(), Value::str(now)),
            ("graphics_floor_mib".into(), numbers(Some(wanted.graphics_floor))),
            ("page_total_mib".into(), numbers(Some(wanted.page_total))),
            ("page_system_mib".into(), numbers(Some(wanted.page_system))),
            ("planned_mib".into(), numbers(Some(wanted.planned))),
            ("graphics_option_mib".into(), graphics),
            ("page_files".into(), page_files),
        ]),
    );
    Ok(all.to_json_pretty())
}

/// What the record says was set, and when.
pub fn recorded(text: &str) -> Result<(Wanted, String), String> {
    let all = json::parse(text)?;
    let set = all.get("set").ok_or("it does not say what was set")?;
    let number = |key: &str| set.get(key).and_then(Value::as_u64).ok_or(format!("no {key}"));
    Ok((
        Wanted {
            graphics_floor: number("graphics_floor_mib")?,
            page_total: number("page_total_mib")?,
            page_system: number("page_system_mib")?,
            planned: number("planned_mib")?,
        },
        set.get("date").and_then(Value::as_str).unwrap_or("an unknown date").to_string(),
    ))
}

/// Whether both values hold, for the service's log and `server status`: a line for each that does not.
pub fn check(record: &str, r: &Readings) -> Vec<String> {
    const AGAIN: &str = "Run `ragon server memory` in PowerShell as administrator";
    let (wanted, date) = match recorded(record) {
        Ok(found) => found,
        Err(why) => return vec![format!("the record of the graphics memory and page file cannot be read ({why}). {AGAIN}.")],
    };
    let mut wrong = Vec::new();
    match r.dedicated {
        None => wrong.push("the graphics memory could not be read".to_string()),
        Some(has) if has < wanted.graphics_floor => {
            wrong.push(format!("the graphics memory is {} and not the {} the Advisor needs", gb(has), gb(wanted.graphics_floor.div_ceil(1024) * 1024)))
        }
        Some(_) => {}
    }
    match r.page_file_active {
        None => wrong.push("the page file could not be read".to_string()),
        Some(has) if has + PAGE_FILE_SLACK_MIB < wanted.page_total => {
            wrong.push(format!("the page file is {has} MB and not the {} MB set on {date}", wanted.page_total))
        }
        Some(_) => {}
    }
    if wrong.is_empty() {
        return vec![format!("graphics memory and page file are as set on {date}")];
    }
    wrong.into_iter().map(|line| format!("{line}. {AGAIN}.")).collect()
}

/// How `server memory` was called.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Form {
    /// Asks, where somebody can be asked.
    Ask,
    /// Says what would change and changes nothing.
    Plan(Option<std::path::PathBuf>),
    /// The unattended form: its own name is the yes to the changes and to the restart.
    SetAndRestart,
}

pub fn parse(words: &[String]) -> Result<Form, String> {
    match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => Ok(Form::Ask),
        ["--plan"] => Ok(Form::Plan(None)),
        ["--plan", "--readings", file] => Ok(Form::Plan(Some(file.into()))),
        ["--set-and-restart"] => Ok(Form::SetAndRestart),
        ref words if words.contains(&"--readings") => Err(format!("--readings needs --plan, which changes nothing\n{USAGE}")),
        _ => Err(USAGE.to_string()),
    }
}

const NEEDS_ADMIN: &str = "this needs administrator rights: open PowerShell with Run as administrator";

/// What [`look`] found, for the question and then for [`carry_out`].
pub struct Seen {
    pub decision: Decision,
    administrator: bool,
    earlier: Option<String>,
}

/// Reads `pc` and decides; changes nothing.
pub fn look(pc: &mut dyn Computer) -> Seen {
    let earlier = pc.record();
    let (administrator, decision) = decide_now(&earlier, pc).map_or_else(
        |why| (false, Decision::Refused(vec![why])),
        |(_, readings, decision)| (readings.administrator == Some(true), decision),
    );
    Seen { decision, earlier: earlier.ok().flatten(), administrator }
}

fn decide_now(earlier: &Result<Option<String>, String>, pc: &mut dyn Computer) -> Result<(Rule, Readings, Decision), String> {
    let rule = Rule::read().map_err(|why| format!("the sizes the Advisor needs cannot be read: {why}"))?;
    let unread = |why: &str| format!("the record of the old values cannot be read: {why}");
    let before = match earlier {
        Ok(text) => text.as_deref().map(recorded).transpose().map_err(|why| unread(&why))?.map(|(wanted, _)| wanted),
        Err(why) => return Err(unread(why)),
    };
    let readings = pc.read();
    let decision = decide(&readings, &rule, before.as_ref());
    Ok((rule, readings, decision))
}

/// Why `change` is not for a run nobody watches; `None` when it is.
pub fn not_unattended(change: &Change) -> Option<String> {
    change
        .windows_waits
        .then(|| "Windows waits for a restart of its own, and nobody is here to agree to both at once: restart this PC first".into())
}

fn recheck(seen: &Seen, change: &Change, pc: &mut dyn Computer) -> Result<(Rule, Readings), Vec<String>> {
    match decide_now(&Ok(seen.earlier.clone()), pc) {
        Ok((_, readings, Decision::Change(_))) if readings.administrator != Some(true) => Err(vec![NEEDS_ADMIN.into()]),
        Ok((rule, readings, Decision::Change(now)))
            if now.graphics == change.graphics && old(&now) == old(change) && now.windows_waits == change.windows_waits =>
        {
            Ok((rule, readings))
        }
        Ok((_, _, Decision::Refused(why))) => Err(why),
        Err(why) => Err(vec![why]),
        _ => Err(vec!["the values have changed since the question. Run this again".into()]),
    }
}

pub(crate) fn check_before_host_changes(seen: &Seen, pc: &mut dyn Computer) -> Result<(), Vec<String>> {
    match &seen.decision {
        Decision::Change(change) => recheck(seen, change, pc).map(|_| ()),
        Decision::Right => Ok(()),
        Decision::Refused(why) => Err(why.clone()),
    }
}

/// Does what [`look`] found, after the yes. The question may have stood for hours: what has changed
/// since stops it.
pub fn carry_out(seen: &Seen, pc: &mut dyn Computer) -> i32 {
    finish(seen, pc, false)
}

pub(crate) fn finish(seen: &Seen, pc: &mut dyn Computer, host_changed: bool) -> i32 {
    let change = match &seen.decision {
        Decision::Change(change) => change,
        Decision::Right => return DONE,
        Decision::Refused(why) => return refuse_after(pc, why, host_changed),
    };
    match recheck(seen, change, pc) {
        Ok((rule, readings)) => apply(change, &rule, &readings, seen.earlier.as_deref(), pc, host_changed),
        Err(why) => refuse_after(pc, &why, host_changed),
    }
}

/// `ragon server memory` on `pc`; the exit code.
pub fn run(form: &Form, pc: &mut dyn Computer) -> i32 {
    let seen = look(pc);
    let change = match &seen.decision {
        Decision::Right => {
            pc.say("Graphics memory and page file are already right for the Advisor. Nothing to do.");
            return DONE;
        }
        Decision::Refused(why) => return refuse(pc, why),
        Decision::Change(change) => change,
    };
    if !matches!(form, Form::Plan(_)) && !seen.administrator {
        return refuse(pc, &[NEEDS_ADMIN.into()]);
    }
    for line in question(change) {
        pc.say(&line);
    }
    if *form == Form::SetAndRestart
        && let Some(why) = not_unattended(change)
    {
        return refuse(pc, &[why]);
    }
    let yes = match form {
        Form::Plan(_) => false,
        Form::SetAndRestart => true,
        Form::Ask => pc.ask("Type yes to do this now and restart: ").is_some_and(|answer| answer.trim().eq_ignore_ascii_case("yes")),
    };
    if !yes {
        pc.say("Nothing was changed. The node works without this; the Advisor on this PC needs it.");
        pc.say("To set it later, run `ragon server memory` in PowerShell as administrator.");
        return NOT_YET;
    }
    carry_out(&seen, pc)
}

fn old(change: &Change) -> Option<&Vec<String>> {
    change.page.as_ref().map(|page| &page.old)
}

fn refuse(pc: &mut dyn Computer, why: &[String]) -> i32 {
    refuse_after(pc, why, false)
}

fn refuse_after(pc: &mut dyn Computer, why: &[String], host_changed: bool) -> i32 {
    pc.say("Graphics memory and page file for the Advisor are not set:");
    for reason in why {
        pc.say(&format!("  {reason}."));
    }
    if host_changed {
        pc.say("The other host settings were applied. The Advisor memory settings were not changed.");
        FAILED
    } else {
        pc.say("Nothing was changed.");
        REFUSED
    }
}

/// The old values first, then the page file, then the graphics memory, whose setter restarts Windows
/// at once. A step that fails puts back what came before it.
fn apply(change: &Change, rule: &Rule, readings: &Readings, earlier: Option<&str>, pc: &mut dyn Computer, host_changed: bool) -> i32 {
    let written = record_text(earlier, readings, change, &pc.now()).and_then(|text| {
        pc.write_record(Some(&text))?;
        if pc.record()?.as_deref() == Some(&text) { Ok(()) } else { Err("it was not there afterwards".into()) }
    });
    if let Err(why) = written {
        let _ = pc.write_record(earlier);
        return refuse_after(pc, &[format!("the old values could not be written down: {why}")], host_changed);
    }
    pc.say("Setting it now. Windows restarts, and `ragon server status` says afterwards whether both values hold.");
    let mut result = change.page.as_ref().map_or(Ok(()), |page| pc.set_page_files(&page.new).map_err(|why| format!("the page file could not be set: {why}")));
    if result.is_ok() {
        result = match change.graphics {
            Some((_, want)) => pc.set_graphics(want).map_err(|why| format!("the graphics memory could not be set: {why}. To set it yourself, {}", by_hand(rule))),
            None => pc.restart().map_err(|why| format!("Windows did not take the restart: {why}")),
        };
    }
    let Err(why) = result else {
        pc.say("If it does not restart within a minute, restart it yourself and do not run this again before that.");
        return DONE;
    };
    pc.say(&format!("Not done: {why}."));
    let back = change.page.as_ref().map_or(Ok(()), |page| pc.set_page_files(&page.old));
    match back.and_then(|()| pc.write_record(earlier)) {
        Ok(()) => pc.say("The page file's setting is as it was, and Windows does not restart."),
        Err(why) => pc.say(&format!(
            "The old page file setting could not be put back: {why}. It was: {}.",
            change.page.as_ref().map(|page| page.old.join(", ")).unwrap_or_default()
        )),
    }
    FAILED
}

/// The way back: what of Ragon's is still set, and the value from before it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Back {
    /// The page file's setting now and before.
    page: Option<(Vec<String>, Vec<String>)>,
    /// The graphics memory's option now and before.
    graphics: Option<(u64, u64)>,
    /// What somebody has changed since: it is only said.
    stays: Vec<String>,
    /// Why it cannot be put back now.
    pub hindered: Vec<String>,
    pub windows_waits: bool,
}

impl Back {
    pub fn changes(&self) -> bool {
        self.page.is_some() || self.graphics.is_some()
    }

    /// The driver restarts Windows when the graphics memory is set. A page file waits for the next start.
    pub fn restarts(&self) -> bool {
        self.graphics.is_some()
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some((have, old)) = self.graphics {
            lines.push(format!("  back     graphics memory: {} now, {} after; Windows restarts once and closes open programs", gb(have), gb(old)));
        }
        if let Some((have, old)) = &self.page {
            lines.push(format!("  back     page file: {} now, {} after the next start of Windows", have.join(", "), old.join(", ")));
        }
        lines.extend(self.stays.iter().map(|line| format!("  stays    {line}")));
        lines.extend(self.hindered.iter().map(|why| format!("  missing  graphics memory and page file: {why}")));
        lines
    }
}

/// Reads what can go back; `None` where Ragon has set nothing. A value that is no longer the one Ragon
/// gave it is the person's, and stays.
///
/// # Errors
/// The record cannot be read, so nothing is known of the old values.
pub fn look_back(pc: &mut dyn Computer) -> Result<Option<Back>, String> {
    let Some(text) = pc.record()? else { return Ok(None) };
    let all = json::parse(&text)?;
    let (Some(before), Some(set)) = (all.get("before"), all.get("set")) else { return Err("it does not hold the old values".into()) };
    let readings = pc.read();
    let mut back = Back { windows_waits: readings.restart_pending == Some(true), ..Back::default() };
    if let Some(ours) = set.get("page_files").and_then(strings) {
        let old = before.get("page_files").and_then(strings).ok_or("it does not hold the old page file setting")?;
        match readings.page_files {
            None => back.hindered.push("the page file's setting could not be read".into()),
            Some(now) if now == ours => back.page = Some((ours, old)),
            Some(now) if now == old => {}
            Some(now) => back.stays.push(format!("page file: {}; it was changed since, and was {} before Ragon", now.join(", "), old.join(", "))),
        }
    }
    if let Some(ours) = set.get("graphics_option_mib").and_then(Value::as_u64) {
        let old = before.get("graphics_option_mib").and_then(Value::as_u64).ok_or("it does not hold the old graphics memory")?;
        match readings.graphics {
            None => back.hindered.push(format!(
                "the graphics driver does not answer. Choose {} under Variable Graphics Memory in AMD Software: Adrenalin Edition, which restarts Windows, then run this again",
                gb(old)
            )),
            Some((now, _)) if now == old => {}
            Some((now, options)) if now == ours => {
                if !options.contains(&old) {
                    back.hindered.push(format!("the graphics driver no longer offers the {} from before", gb(old)));
                }
                match readings.encryption_on {
                    Some(false) => {}
                    Some(true) => back.hindered.push("BitLocker protection is on for the system drive: have the recovery key at hand and suspend the protection first".into()),
                    None => back.hindered.push("whether the system drive is encrypted could not be read".into()),
                }
                back.graphics = Some((now, old));
            }
            Some((now, _)) => back.stays.push(format!("graphics memory: {}; it was changed since, and was {} before Ragon", gb(now), gb(old))),
        }
    }
    Ok(Some(back))
}

/// Puts back what [`look_back`] found, after the yes; the page file first, because the graphics driver
/// restarts Windows at once. The record goes when nothing of Ragon's is left.
pub fn carry_back(back: &Back, pc: &mut dyn Computer) -> i32 {
    let now = look_back(pc);
    if !matches!(&now, Ok(Some(now)) if now.page == back.page && now.graphics == back.graphics && now.hindered.is_empty()) {
        pc.say("The graphics memory and the page file are not put back: they have changed since the question. Run this again.");
        return FAILED;
    }
    let mut result = back.page.as_ref().map_or(Ok(()), |(_, old)| pc.set_page_files(old).map_err(|why| format!("the page file: {why}")));
    if let (Ok(()), Some((_, old))) = (&result, back.graphics) {
        result = pc.set_graphics(old).map_err(|why| format!("the graphics memory: {why}"));
        if result.is_err()
            && let Some((ours, _)) = &back.page
        {
            // Both or neither: the two sizes belong together.
            let _ = pc.set_page_files(ours);
        }
    }
    if let Err(why) = result {
        pc.say(&format!("Not put back: {why}. The old values stay written down."));
        return FAILED;
    }
    if let Err(why) = pc.write_record(None) {
        pc.say(&format!("The old values are back, but their record could not be removed: {why}."));
    }
    pc.tidy();
    if back.restarts() {
        pc.say("The old graphics memory is set. If Windows does not restart within a minute, restart it yourself.");
    } else if back.page.is_some() {
        pc.say("The old page file setting is back; Windows uses it after its next start.");
    }
    DONE
}

/// `server memory`, from the command line.
pub fn run_cli(words: &[String]) -> i32 {
    let form = match parse(words) {
        Ok(form) => form,
        Err(message) => {
            eprintln!("{message}");
            return 2;
        }
    };
    if let Form::Plan(Some(file)) = &form {
        return match std::fs::read_to_string(file).map_err(|e| e.to_string()).and_then(|text| Readings::parse(&text)) {
            Ok(readings) => run(&form, &mut FromFile(readings)),
            Err(why) => {
                eprintln!("{}: {why}", file.display());
                2
            }
        };
    }
    #[cfg(windows)]
    return run(&form, &mut crate::memory_setup_windows::ThisPc);
    #[cfg(not(windows))]
    {
        eprintln!("`server memory` sets a Windows node's memory; here only --plan --readings FILE runs.");
        2
    }
}

/// The readings of a file. It has nothing to change, and says so when asked to.
pub(crate) struct FromFile(pub(crate) Readings);

const ONLY_READ: &str = "these are the readings of a file";

impl Computer for FromFile {
    fn read(&mut self) -> Readings {
        self.0.clone()
    }
    fn record(&mut self) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn write_record(&mut self, _: Option<&str>) -> Result<(), String> {
        Err(ONLY_READ.into())
    }
    fn set_page_files(&mut self, _: &[String]) -> Result<(), String> {
        Err(ONLY_READ.into())
    }
    fn set_graphics(&mut self, _: u64) -> Result<(), String> {
        Err(ONLY_READ.into())
    }
    fn restart(&mut self) -> Result<(), String> {
        Err(ONLY_READ.into())
    }
    fn ask(&mut self, _: &str) -> Option<String> {
        None
    }
    fn say(&mut self, line: &str) {
        println!("{line}");
    }
    fn now(&self) -> String {
        String::new()
    }
}

#[cfg(test)]
#[path = "memory_setup_tests.rs"]
mod tests;
