//! Which process is the web page's server on Windows, and what ends it. One rule for everything that
//! ends one: `ragon web stop`, `ragon web start` over a running server, `ragon uninstall` and
//! `ragon update` on a node (page_process/node.rs); `install.ps1` has the same rule in PowerShell
//! (`Get-NodeWebPage`).
//!
//! A process number says nothing by itself: Windows gives it out again. So the process is opened
//! first, and as long as it is held its number stays its own. Everything is then read from it, and it
//! is ended through the same handle:
//! - the server this home's `server.json` names: the number and the time the process started at. A
//!   record of a version that wrote no time is proven by the server's own answer, given for the
//!   home's token, or is known to be left over when the process is younger than the record;
//! - run by the account that asks (its SID);
//! - its program, with links and junctions followed, is `ragon.exe`.
//!
//! What it started goes with it when each step down has the same account and a program of the same
//! folder: the agent's server, never what a session runs in a shell. A process that cannot be proven
//! to be the server is left alone, with its record, and the person reads what its owner can run.
//!
//! The same goes for the task that starts the page at the sign-in ([`Task`]): its exact name, its
//! account and its one action, read again in the call that removes or starts it.
//!
//! The rules are written over [`Machine`], so they are tested everywhere; [`windows`] is the real one.

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use serde_json::Value;

/// What a held process is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// When it started, in Windows' own count (100 ns since 1601).
    pub started: u64,
    /// Its account, `S-1-...`; empty when it cannot be read.
    pub owner: String,
    /// Its program, links and junctions followed.
    pub image: PathBuf,
}

/// An open process: its number is nobody else's while this lives.
pub trait Held {
    fn facts(&self) -> io::Result<Facts>;
    fn gone(&self) -> bool;
    /// Ends it and waits until it has ended.
    fn end(&self, wait: Duration) -> io::Result<()>;
}

/// What the rules ask of the machine.
pub trait Machine {
    /// Opens a running process; None when there is none of this number.
    fn hold(&self, pid: u32) -> io::Result<Option<Box<dyn Held>>>;
    /// Every process with the number of the one that started it.
    fn processes(&self) -> io::Result<Vec<(u32, u32)>>;
    /// The account that asks.
    fn account(&self) -> io::Result<String>;
    /// An account as people write it.
    fn name(&self, account: &str) -> String {
        account.to_string()
    }
    /// When Windows started, in the count of [`Facts::started`]; None when it is not known.
    fn booted(&self) -> Option<u64> {
        None
    }
    /// `path` with links and junctions followed.
    fn resolved(&self, path: &Path) -> PathBuf;
    /// The process that answers on `port` for the token of the home whose state folder this is.
    fn answers(&self, state: &Path, port: u16) -> Option<u32>;
}

/// What the server wrote when it started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub pid: u32,
    pub port: u16,
    pub lan: bool,
    /// None in the record of a version that did not write it.
    pub started: Option<u64>,
    /// When the record was written, in the count of [`Facts::started`].
    written: u64,
}

const TO_1970: u64 = 116_444_736_000_000_000;
const WAIT: Duration = Duration::from_secs(10);

impl Record {
    pub fn read(state: &Path) -> Option<Self> {
        let path = state.join("server.json");
        let text = std::fs::read_to_string(&path).ok()?;
        let written = std::fs::metadata(&path).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        let value: Value = serde_json::from_str(&text).ok()?;
        Some(Self {
            pid: u32::try_from(value.get("pid")?.as_u64()?).ok()?,
            port: value.get("port").and_then(Value::as_u64).and_then(|port| u16::try_from(port).ok()).unwrap_or(crate::server::DEFAULT_PORT),
            lan: value.get("lan").and_then(Value::as_bool).unwrap_or(false),
            started: value.get("started").and_then(Value::as_str).and_then(|text| text.parse().ok()),
            written: TO_1970 + u64::try_from(written.as_nanos() / 100).ok()?,
        })
    }
}

/// One process of the server, held.
struct Member {
    pid: u32,
    facts: Facts,
    held: Box<dyn Held>,
}

/// This home's server, proven and held.
pub struct Server {
    pub record: Record,
    pub facts: Facts,
    state: PathBuf,
    /// The server first, then what it started.
    members: Vec<Member>,
}

/// Paths as Windows compares them.
fn plain(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\").to_lowercase();
    text.strip_prefix(r"\\?\").map_or(text.clone(), str::to_string)
}

/// The last part of a path, whichever system's separators it has.
fn last(path: &str) -> (&str, &str) {
    path.rsplit_once('\\').unwrap_or(("", path))
}

/// `ragon.exe`, or the name an update of the client gives a running one (`ragon.exe.old`, `.2.old`).
fn is_ragon(image: &Path) -> bool {
    let image = plain(image);
    let name = last(&image).1;
    name == "ragon.exe" || (name.starts_with("ragon.exe.") && name.ends_with(".old"))
}

/// Whether the program `image` lies below `root`; both resolved.
pub fn under(image: &Path, root: &Path) -> bool {
    plain(image).strip_prefix(plain(root).trim_end_matches('\\')).is_some_and(|rest| rest.starts_with('\\'))
}

/// This home's server when it runs; None when it does not. An error when a process has the number in
/// the record and cannot be proven to be the server, or not to be it: nothing is changed then.
pub fn find(state: &Path, machine: &dyn Machine) -> Result<Option<Server>, String> {
    let Some(record) = Record::read(state) else { return Ok(None) };
    let pid = record.pid;
    let file = state.join("server.json");
    let refuse = |why: String, then: &str| {
        Err(format!("Process {pid}, which {} names as this home's web server, {why}. It was left alone, and so was that file. {then}", file.display()))
    };
    let unclear = format!(
        "Look with `ragon web status`: when the server runs, run `ragon web stop` in a shell of the account that started it (an elevated one when it was started there); when it does not, delete {}",
        file.display()
    );
    // Left over from before Windows started: no process can be that old.
    let outlived = machine.booted().is_some_and(|booted| record.written < booted);
    let held = match machine.hold(pid) {
        Ok(Some(held)) => held,
        Ok(None) => return Ok(None),
        Err(_) if outlived => return Ok(None),
        Err(err) => return refuse(format!("cannot be looked at ({err})"), &unclear),
    };
    let facts = match held.facts() {
        Ok(facts) => facts,
        Err(_) if held.gone() || outlived => return Ok(None),
        Err(err) => return refuse(format!("cannot be looked at ({err})"), &unclear),
    };
    match record.started {
        Some(started) if started != facts.started => return Ok(None),
        Some(_) => {}
        None if machine.answers(state, record.port) == Some(pid) && !held.gone() => {}
        None if facts.started > record.written => return Ok(None),
        None => return refuse("could not be proven to be it".into(), &unclear),
    }
    let account = machine.account().map_err(|err| format!("Could not read this account: {err}"))?;
    if facts.owner.is_empty() {
        return refuse(format!("is run by {UNREAD}"), &unclear);
    }
    if facts.owner != account {
        let owner = machine.name(&facts.owner);
        return refuse(format!("is run by {owner}"), &format!("Run `ragon web stop` as {owner}"));
    }
    if !is_ragon(&facts.image) {
        return refuse(format!("runs {}, which is not ragon.exe", facts.image.display()), &unclear);
    }
    let mut server = Server { record, facts: facts.clone(), state: state.to_owned(), members: vec![Member { pid, facts, held }] };
    server.gather(machine).map_err(|err| format!("Could not list what the web server (process {pid}) started: {err}"))?;
    Ok(Some(server))
}

impl Server {
    /// Takes in what the server started. The parents are held, so a number in the list is theirs.
    fn gather(&mut self, machine: &dyn Machine) -> io::Result<()> {
        let folder = |image: &Path| last(&plain(image)).0.to_string();
        let home = folder(&self.facts.image);
        let listed = machine.processes()?;
        let mut at = 0;
        while at < self.members.len() {
            let (parent, began) = (self.members[at].pid, self.members[at].facts.started);
            for &(pid, _) in listed.iter().filter(|(pid, by)| *by == parent && *pid != parent) {
                if self.members.iter().any(|member| member.pid == pid) {
                    continue;
                }
                let Ok(Some(held)) = machine.hold(pid) else { continue };
                let Ok(facts) = held.facts() else { continue };
                // An older one was started by another process that had the parent's number.
                if facts.started >= began && facts.owner == self.facts.owner && folder(&facts.image) == home {
                    self.members.push(Member { pid, facts, held });
                }
            }
            at += 1;
        }
        Ok(())
    }

    pub fn pid(&self) -> u32 {
        self.record.pid
    }

    /// The numbers of the server and of what it started.
    pub fn pids(&self) -> Vec<u32> {
        self.members.iter().map(|member| member.pid).collect()
    }

    /// Ends the server, then what it started. The record goes once the server has ended: a killed one
    /// cannot remove it.
    pub fn end(mut self, machine: &dyn Machine) -> Result<(), String> {
        let pid = self.pid();
        end(&self.members[0]).map_err(|why| {
            format!("The Ragon web server (process {pid}) still runs: {why}. Run `ragon web stop` again from a shell that may end it (an elevated one when the server runs elevated).")
        })?;
        crate::cli::remove_server_file_if_ours(&self.state, pid);
        // What it started in its last moments too.
        let listed = self.gather(machine);
        let stuck: Vec<String> = self.members[1..].iter().filter_map(|member| end(member).err().map(|why| format!("process {} ({why})", member.pid))).collect();
        if !stuck.is_empty() {
            return Err(format!("The Ragon web server has ended, but what it started still runs: {}", stuck.join(", ")));
        }
        listed.map_err(|err| format!("The Ragon web server has ended, but what it started could not be listed: {err}"))
    }
}

fn end(member: &Member) -> Result<(), String> {
    match member.held.end(WAIT) {
        Err(err) if !member.held.gone() => Err(err.to_string()),
        _ => Ok(()),
    }
}

/// A process that runs a program of a folder and is not known to be anybody's to end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Other {
    pub pid: u32,
    pub image: PathBuf,
    /// Its account; None when it is the one that asks.
    pub owner: Option<String>,
}

/// The account of a process whose account cannot be read.
const UNREAD: &str = "an account that cannot be read";

/// What runs from below `root` besides `known` (the page), the processes `services` of the service
/// manager with what they started, and this program (`own`) with what started it.
pub fn others(root: &Path, known: &[u32], services: &[u32], own: u32, machine: &dyn Machine) -> io::Result<Vec<Other>> {
    let (root, account) = (machine.resolved(root), machine.account()?);
    // Held together, so that no number changes hands between the looks at them.
    let all: Vec<(u32, u32, Facts, Box<dyn Held>)> = machine
        .processes()?
        .into_iter()
        .filter_map(|(pid, parent)| {
            // Its program cannot be read: the system's own protected ones, never the node's.
            let held = machine.hold(pid).ok()??;
            Some((pid, parent, held.facts().ok()?, held))
        })
        .collect();
    let of = |pid: u32| all.iter().find(|one| one.0 == pid);
    let mut left: Vec<u32> = known.to_vec();
    let mut next: Vec<u32> = services.iter().copied().filter(|pid| *pid != 0).collect();
    while let Some(pid) = next.pop() {
        left.push(pid);
        if let Some(service) = of(pid) {
            next.extend(all.iter().filter(|one| one.1 == pid && one.2.started >= service.2.started && !left.contains(&one.0)).map(|one| one.0));
        }
    }
    let mut at = of(own);
    left.push(own);
    while let Some(one) = at {
        at = of(one.1).filter(|parent| parent.2.started <= one.2.started && !left.contains(&parent.0));
        left.extend(at.map(|parent| parent.0));
    }
    Ok(all
        .iter()
        .filter(|(pid, _, facts, held)| under(&facts.image, &root) && !left.contains(pid) && !held.gone())
        .map(|(pid, _, facts, _)| Other { pid: *pid, image: facts.image.clone(), owner: (facts.owner != account).then(|| if facts.owner.is_empty() { UNREAD.into() } else { machine.name(&facts.owner) }) })
        .collect())
}

/// Runs a PowerShell script; its output, or what it said went wrong.
pub type Shell<'a> = &'a dyn Fn(&str) -> Result<String, String>;

/// A task of the Task Scheduler's own folder.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Task {
    pub name: String,
    /// The account it runs as, `S-1-...`; empty when that is not one account.
    pub owner: String,
    /// The program and the arguments of its one action; empty when it has another or more.
    pub execute: String,
    pub arguments: String,
    /// The SHA-256 of its text.
    pub mark: String,
}

/// What a task of `ragon web start` serves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Serves {
    pub ragon: PathBuf,
    pub lan: bool,
    pub port: u16,
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The start of each script: `$f` the folder, `$t` the task of exactly this name or nothing, `$m` its mark.
fn task_script(name: &str) -> String {
    format!(
        "$ErrorActionPreference='Stop'; $s=New-Object -ComObject Schedule.Service; $s.Connect(); $f=$s.GetFolder('\\'); \
$t=@($f.GetTasks(1) | Where-Object {{ $_.Name -eq {} }})[0]; \
if ($t) {{ $h=[Security.Cryptography.SHA256]::Create(); $m=[BitConverter]::ToString($h.ComputeHash([Text.Encoding]::UTF8.GetBytes($t.Xml))) }}; ",
        quoted(name)
    )
}

impl Task {
    /// The task of this name, whoever made it.
    pub fn read(name: &str, shell: Shell) -> Result<Option<Self>, String> {
        let script = task_script(name)
            + "if (-not $t) { 'null'; return }; $x=[xml]$t.Xml; $p=@($x.Task.Principals.Principal); $u=''; \
if ($p.Count -eq 1 -and $p[0].UserId) { $u=[string]$p[0].UserId; if ($u -notlike 'S-1-*') { \
$u=(New-Object Security.Principal.NTAccount($u)).Translate([Security.Principal.SecurityIdentifier]).Value } }; \
$a=@($x.Task.Actions.ChildNodes | Where-Object { $_.NodeType -eq 'Element' }); $e=''; $g=''; \
if ($a.Count -eq 1 -and $a[0].LocalName -eq 'Exec') { $e=[string]$a[0].Command; $g=[string]$a[0].Arguments }; \
$j=ConvertTo-Json -Compress -InputObject @{ name=$t.Name; owner=$u; execute=$e; arguments=$g; mark=$m }; \
[regex]::Replace($j, '[^\\x00-\\x7f]', { param($c) '\\u{0:x4}' -f [int][char]$c.Value })";
        serde_json::from_str(shell(&script)?.trim()).map_err(|err| format!("the task {name} could not be read: {err}"))
    }

    /// What it serves, when it is what `ragon web start` writes for `account`; None for any other.
    pub fn serves(&self, account: &str, machine: &dyn Machine) -> Option<Serves> {
        if self.owner != account || !self.execute.eq_ignore_ascii_case("conhost.exe") {
            return None;
        }
        let words = words(&self.arguments);
        let mut words = words.iter().map(String::as_str);
        if words.next() != Some("--headless") {
            return None;
        }
        let ragon = machine.resolved(Path::new(words.next()?));
        if !is_ragon(&ragon) || words.next() != Some("web") || words.next() != Some("serve") {
            return None;
        }
        let mut serves = Serves { ragon, lan: false, port: crate::server::DEFAULT_PORT };
        while let Some(word) = words.next() {
            match word {
                "--lan" => serves.lan = true,
                "--port" => serves.port = words.next()?.parse().ok()?,
                "--log" => drop(words.next()?),
                _ => return None,
            }
        }
        Some(serves)
    }

    /// `call` on the task, when it is still the one that was read.
    fn act(&self, call: &str, shell: Shell) -> Result<(), String> {
        let script = task_script(&self.name) + &format!("if (-not $t -or $m -ne {}) {{ throw 'the task is no longer the one that was looked at' }}; {call}", quoted(&self.mark));
        shell(&script).map(drop).map_err(|why| format!("the task \"{}\": {why}", self.name))
    }

    pub fn remove(&self, shell: Shell) -> Result<(), String> {
        self.act("$f.DeleteTask($t.Name, 0)", shell)
    }

    pub fn run(&self, shell: Shell) -> Result<(), String> {
        self.act("[void]$t.Run($null)", shell)
    }
}

/// A command line in words, as Windows' own rule reads what `windows_quote` wrote.
fn words(line: &str) -> Vec<String> {
    let (mut all, mut word, mut open, mut inside) = (Vec::new(), String::new(), false, false);
    let mut slashes = 0;
    for c in line.chars() {
        match c {
            '\\' => {
                slashes += 1;
                continue;
            }
            '"' => {
                word.push_str(&"\\".repeat(slashes / 2));
                open = true;
                if slashes % 2 == 1 { word.push('"') } else { inside = !inside }
            }
            _ => {
                word.push_str(&"\\".repeat(slashes));
                open |= slashes > 0;
                if c.is_whitespace() && !inside {
                    if std::mem::take(&mut open) {
                        all.push(std::mem::take(&mut word));
                    }
                } else {
                    word.push(c);
                    open = true;
                }
            }
        }
        slashes = 0;
    }
    word.push_str(&"\\".repeat(slashes));
    if open || slashes > 0 {
        all.push(word);
    }
    all
}

/// This home's server and the task that starts it at the sign-in, both proven, before either changes.
pub struct Running {
    server: Option<Server>,
    task: Option<Task>,
}

impl Running {
    /// `task`: the name of this account's task; None when the home is not the one it serves.
    pub fn look(state: &Path, task: Option<&str>, machine: &dyn Machine, shell: Shell) -> Result<Self, String> {
        let server = find(state, machine)?;
        let Some(name) = task else { return Ok(Self { server, task: None }) };
        let account = machine.account().map_err(|err| format!("Could not read this account: {err}"))?;
        let task = Task::read(name, shell)?;
        if let Some(task) = &task
            && task.serves(&account, machine).is_none()
        {
            return Err(format!(
                "Nothing was stopped: the task \"{name}\" is not the one `ragon web start` writes for this account. Look at it in the Task Scheduler; to remove it: schtasks /Delete /TN \"{name}\""
            ));
        }
        Ok(Self { server, task })
    }

    /// Removes the task; false when there was none.
    pub fn remove_task(&self, shell: Shell) -> Result<bool, String> {
        self.task.as_ref().map_or(Ok(false), |task| task.remove(shell).map(|()| true))
    }

    /// Ends the server; false when none ran. A record of one that is gone goes too.
    pub fn end(self, state: &Path, machine: &dyn Machine) -> Result<bool, String> {
        match self.server {
            Some(server) => server.end(machine).map(|()| true),
            None => {
                if let Some(record) = Record::read(state) {
                    crate::cli::remove_server_file_if_ours(state, record.pid);
                }
                Ok(false)
            }
        }
    }
}

/// When this process started, for its record.
#[cfg(windows)]
pub fn started() -> Option<u64> {
    windows::started()
}

pub mod node;
#[cfg(windows)]
pub mod windows;

#[cfg(test)]
mod tests;
