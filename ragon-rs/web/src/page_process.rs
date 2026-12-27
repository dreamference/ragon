//! Which process is the web page's server on Windows, and what ends it. One rule for everything that
//! ends one: `ragon web stop`, `ragon web start` over a running server, `ragon uninstall` and
//! `ragon update` on a node (page_process/node.rs); `install.ps1` has the same rule in PowerShell
//! (`Get-NodeWebPage`).
//!
//! One rule: the instance that was examined is the instance that is ended, its record is the only one
//! removed, and a fact that cannot be read is a refusal with the command for the owner. The real place of
//! a program is such a fact: a path whose links cannot be followed says nothing about where it leads.
//!
//! A process number says nothing by itself: Windows gives it out again. So the process is opened
//! first, and as long as it is held its number stays its own. Everything is then read from it, and it
//! is ended through the same handle:
//! - the server this home's `server.json` names: the number and the time the process started at. A
//!   record of a version that wrote no time (up to v0.9.11.1) is proven when the process started
//!   before the record was written, so had that number then, and is the one that listens on the
//!   record's port. What the port answers proves nothing: any program can answer, and on a second
//!   computer of the home it names the primary;
//! - run by the account that asks (its SID);
//! - its program, with links and junctions followed, is `ragon.exe`.
//!
//! What it started goes with it when each step down has the same account and a program of the same
//! folder: the agent's server, never what a session runs in a shell. The parent is read from the held
//! child. A process that cannot be proven to be the server is left alone, with its record, and the
//! person reads what its owner can run.
//!
//! The same goes for the task that starts the page at the sign-in ([`Task`]): its exact name, its
//! account and its one action, read again in the call that removes or starts it.
//!
//! The rules are written over [`Machine`], so they are tested everywhere; [`windows`] is the real one.

use std::collections::BTreeSet;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use serde_json::Value;

/// What a held process is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    /// When it started, in Windows' own count (100 ns since 1601).
    pub started: u64,
    /// The number of the process that started it, which may have ended since.
    pub parent: u32,
    /// Its account, `S-1-...`; empty when it cannot be read.
    pub owner: String,
    /// Its program. [`Held::facts`] says it as Windows names it, [`look`] with links and junctions followed.
    pub image: PathBuf,
}

/// An open process: its number is nobody else's while this lives.
pub trait Held {
    fn facts(&self) -> io::Result<Facts>;
    fn gone(&self) -> bool;
    /// Ends it and waits until it has ended.
    fn end(&self, wait: Duration) -> io::Result<()>;
}

/// What the list of all processes says of one, which also has those nobody may open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub pid: u32,
    pub parent: u32,
    /// In the count of [`Facts::started`].
    pub started: u64,
    /// The file name of its program.
    pub name: String,
}

/// What a web server says on its port: the status, and the process it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub pid: Option<u32>,
}

/// What the rules ask of the machine.
pub trait Machine {
    /// Opens a running process; None when there is none of this number.
    fn hold(&self, pid: u32) -> io::Result<Option<Box<dyn Held>>>;
    fn processes(&self) -> io::Result<Vec<Listed>>;
    /// The account that asks.
    fn account(&self) -> io::Result<String>;
    /// An account as people write it.
    fn name(&self, account: &str) -> String {
        account.to_string()
    }
    /// `path` with links and junctions followed; an error when they cannot be, never `path` itself.
    fn resolved(&self, path: &Path) -> io::Result<PathBuf> {
        path.canonicalize()
    }
    /// Moves a record aside.
    fn move_aside(&self, record: &Path, taken: &Path) -> io::Result<()> {
        std::fs::rename(record, taken)
    }
    /// Gives a file that was moved aside its name again.
    fn put_back(&self, taken: &Path, record: &Path) -> io::Result<()> {
        name_again(taken, record)
    }
    /// Whether the process listens on this port, as Windows' own table has it.
    fn listens(&self, pid: u32, port: u16) -> io::Result<bool>;
    /// What is answered on `port` for the token of the home whose state folder this is; no redirect is
    /// followed.
    fn answers(&self, state: &Path, port: u16) -> Option<Answer>;
    /// The file names of the programs below a folder, in lower case.
    fn programs(&self, root: &Path) -> io::Result<BTreeSet<String>>;
}

/// A second name for a file that was moved aside: a link never replaces what another writer has put
/// there since.
fn name_again(taken: &Path, record: &Path) -> io::Result<()> {
    std::fs::hard_link(taken, record)
}

/// What the server wrote when it started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub pid: u32,
    pub port: u16,
    pub lan: bool,
    /// None in the record of a version that did not write it.
    pub started: Option<u64>,
    file: File,
}

/// The file of a record as it was looked at.
#[derive(Clone, Debug, PartialEq, Eq)]
struct File {
    text: String,
    /// When it was written, in the count of [`Facts::started`].
    written: u64,
}

const TO_1970: u64 = 116_444_736_000_000_000;
const WAIT: Duration = Duration::from_secs(10);

impl File {
    fn read(path: &Path) -> io::Result<Self> {
        // The time and the text of one file: a writer puts another in its place.
        let mut file = std::fs::File::open(path)?;
        let written = file.metadata()?.modified()?.duration_since(UNIX_EPOCH).map_err(io::Error::other)?;
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        Ok(Self { text, written: TO_1970 + u64::try_from(written.as_nanos() / 100).map_err(io::Error::other)? })
    }
}

fn record_file(state: &Path) -> PathBuf {
    state.join("server.json")
}

impl Record {
    /// None when there is none. One that cannot be read may be a running server's.
    pub fn read(state: &Path) -> Result<Option<Self>, String> {
        let path = record_file(state);
        let unread = |why: String| {
            format!(
                "{}, in which this home's web server writes what it is, cannot be read ({why}), so nothing was stopped. Look with `ragon web status`: when no server runs, delete that file",
                path.display()
            )
        };
        let file = match File::read(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(unread(err.to_string())),
        };
        let value: Value = serde_json::from_str(&file.text).map_err(|err| unread(err.to_string()))?;
        Self::parse(&value, file).map(Some).ok_or_else(|| unread("it does not say which process it is".into()))
    }

    fn parse(value: &Value, file: File) -> Option<Self> {
        let field = |name: &str| value.get(name).filter(|value| !value.is_null());
        Some(Self {
            pid: u32::try_from(field("pid")?.as_u64()?).ok()?,
            port: match field("port") {
                Some(port) => u16::try_from(port.as_u64()?).ok()?,
                None => crate::server::DEFAULT_PORT,
            },
            lan: match field("lan") {
                Some(lan) => lan.as_bool()?,
                None => false,
            },
            started: match field("started") {
                Some(started) => Some(started.as_str()?.parse().ok()?),
                None => None,
            },
            file,
        })
    }

    /// Removes the file while it is still this record. An error when another server wrote its own in between
    /// and that one could not be put back: it is kept, and named.
    fn remove(&self, state: &Path, machine: &dyn Machine) -> Result<(), String> {
        let path = record_file(state);
        let mine = |path: &Path| File::read(path).is_ok_and(|file| file == self.file);
        if !mine(&path) {
            return Ok(());
        }
        // Taken away first: what is looked at then is what is removed.
        let taken = state.join(format!("server.json.{}-{}", std::process::id(), crate::auth::random_hex(4)));
        if machine.move_aside(&path, &taken).is_err() {
            return Ok(());
        }
        if !mine(&taken)
            && let Err(err) = machine.put_back(&taken, &path)
        {
            let (file, kept) = (path.display(), taken.display());
            return Err(if err.kind() == io::ErrorKind::AlreadyExists {
                format!("two other web servers of this home wrote {file} meanwhile. The later one's is there; the earlier one's is kept as {kept}. Look with `ragon web status`, and delete {kept} when only one runs")
            } else {
                format!("another web server of this home wrote {file} meanwhile, and that file could not be put back ({err}). It is kept as {kept}: rename it to server.json, or `ragon web stop` does not find that server")
            });
        }
        let _ = std::fs::remove_file(&taken);
        Ok(())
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

/// What a held process is, with the real place of its program. An error when that cannot be read: the path
/// alone does not say whose program it is.
fn look(held: &dyn Held, machine: &dyn Machine) -> io::Result<Facts> {
    let facts = held.facts()?;
    let image = place(&facts.image, machine).map_err(io::Error::other)?;
    Ok(Facts { image, ..facts })
}

/// The real place of a program, or why it is unknown.
fn place(image: &Path, machine: &dyn Machine) -> Result<PathBuf, String> {
    machine.resolved(image).map_err(|err| format!("the real place of {} cannot be read: {err}", image.display()))
}

/// What the record of a home leads to.
pub enum Found {
    /// There is no record.
    Nothing,
    /// The server that wrote it has ended.
    Stale(Record),
    Server(Server),
}

impl Found {
    pub fn server(self) -> Option<Server> {
        match self {
            Self::Server(server) => Some(server),
            Self::Nothing | Self::Stale(_) => None,
        }
    }
}

/// Why nothing is ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub why: String,
    /// The process it is about; None when the record itself cannot be read.
    pub pid: Option<u32>,
    /// Its program, when that could be read.
    pub image: Option<PathBuf>,
}

/// This home's server. An error when a process has the number in the record and cannot be proven to
/// be the server, or not to be it: nothing is changed then.
pub fn find(state: &Path, machine: &dyn Machine) -> Result<Found, Refusal> {
    let bare = |why| Refusal { why, pid: None, image: None };
    let Some(record) = Record::read(state).map_err(bare)? else { return Ok(Found::Nothing) };
    let (pid, file) = (record.pid, record_file(state));
    let refuse = |image: Option<&Path>, why: String, then: &str| {
        let why = format!("Process {pid}, which {} names as this home's web server, {why}. It was left alone, and so was that file. {then}", file.display());
        Err(Refusal { why, pid: Some(pid), image: image.map(Path::to_path_buf) })
    };
    let unclear = format!(
        "Look with `ragon web status`: when the server runs, run `ragon web stop` in a shell of the account that started it (an elevated one when it was started there); when it does not, delete {}",
        file.display()
    );
    // A version that wrote no time: whether a process that started then has the record's number by chance.
    let later = |started: u64| -> io::Result<bool> { Ok(started > record.file.written && !machine.listens(pid, record.port)?) };
    let unread = |err: io::Error, record: Record| {
        // Nobody may open it. The list of all processes still says when it started.
        let other = machine.processes().is_ok_and(|all| match (all.iter().find(|one| one.pid == pid), record.started) {
            (None, _) => true,
            (Some(one), Some(started)) => one.started != started,
            (Some(one), None) => later(one.started).unwrap_or(false),
        });
        if other { Ok(Found::Stale(record)) } else { refuse(None, format!("cannot be looked at ({err})"), &unclear) }
    };
    let held = match machine.hold(pid) {
        Ok(Some(held)) => held,
        Ok(None) => return Ok(Found::Stale(record)),
        Err(err) => return unread(err, record.clone()),
    };
    let facts = match look(held.as_ref(), machine) {
        Ok(facts) => facts,
        Err(_) if held.gone() => return Ok(Found::Stale(record)),
        Err(err) => return unread(err, record.clone()),
    };
    let image = Some(facts.image.as_path());
    let proven = match record.started {
        Some(started) if started != facts.started => return Ok(Found::Stale(record)),
        Some(_) => true,
        None => match machine.listens(pid, record.port) {
            _ if held.gone() => return Ok(Found::Stale(record)),
            Err(err) => return refuse(image, format!("could not be proven to be it: who listens on port {} cannot be read ({err})", record.port), &unclear),
            Ok(listens) => match (facts.started <= record.file.written, listens) {
                (false, false) => return Ok(Found::Stale(record)),
                (before, listens) => before && listens,
            },
        },
    };
    if !proven {
        return refuse(image, "could not be proven to be it".into(), &unclear);
    }
    let account = machine.account().map_err(|err| bare(format!("Could not read this account: {err}")))?;
    if facts.owner.is_empty() {
        return refuse(image, format!("is run by {UNREAD}"), &unclear);
    }
    if facts.owner != account {
        let owner = machine.name(&facts.owner);
        return refuse(image, format!("is run by {owner}"), &format!("Run `ragon web stop` as {owner}"));
    }
    if !is_ragon(&facts.image) {
        return refuse(image, format!("runs {}, which is not ragon.exe", facts.image.display()), &unclear);
    }
    let mut server = Server { record: record.clone(), facts: facts.clone(), state: state.to_owned(), members: vec![Member { pid, facts: facts.clone(), held }] };
    match server.gather(machine) {
        Ok(()) => Ok(Found::Server(server)),
        Err(why) => refuse(image, format!("started programs that cannot all be looked at ({why})"), &unclear),
    }
}

/// This home's server, when it listens on `port` and says that it serves.
pub fn up(state: &Path, port: u16, machine: &dyn Machine) -> Option<Server> {
    let server = find(state, machine).ok()?.server()?;
    let serving = server.record.port == port
        && machine.listens(server.pid(), port).unwrap_or(false)
        && machine.answers(state, port).is_some_and(|answer| serves(answer, server.pid()));
    serving.then_some(server)
}

/// Whether an answer on the port of the server `pid` says that it serves: it names itself, or it is a
/// second computer of the home, whose page sends everybody to the primary (307), serves only that
/// (403), or does not find it or waits for one (503).
fn serves(answer: Answer, pid: u32) -> bool {
    match answer.status {
        200 => answer.pid == Some(pid),
        307 | 403 | 503 => true,
        _ => false,
    }
}

/// Why a server, or what it started, still runs, or the record of another one is not in its place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failed {
    pub why: String,
    /// The server itself has ended.
    pub ended: bool,
}

impl Server {
    /// Takes in what the server started. The parents are held, so a number a held child names as its
    /// parent's is theirs, unless the child is older.
    fn gather(&mut self, machine: &dyn Machine) -> Result<(), String> {
        let folder = |image: &Path| last(&plain(image)).0.to_string();
        let home = folder(&self.facts.image);
        let listed = machine.processes().map_err(|err| err.to_string())?;
        let mut unread = Vec::new();
        let mut at = 0;
        while at < self.members.len() {
            let (parent, began) = (self.members[at].pid, self.members[at].facts.started);
            for one in listed.iter().filter(|one| one.parent == parent && one.pid != parent) {
                if self.members.iter().any(|member| member.pid == one.pid) {
                    continue;
                }
                let looked = match machine.hold(one.pid) {
                    Ok(None) => continue,
                    Ok(Some(held)) => match look(held.as_ref(), machine) {
                        Err(_) if held.gone() => continue,
                        facts => facts.map(|facts| (facts, held)),
                    },
                    Err(err) => Err(err),
                };
                match looked {
                    Ok((facts, held)) => {
                        if facts.parent == parent && facts.started >= began && facts.owner == self.facts.owner && folder(&facts.image) == home {
                            self.members.push(Member { pid: one.pid, facts, held });
                        }
                    }
                    // What the server itself starts is ragon.exe; another name is a session's program.
                    Err(err) if one.started >= began && is_ragon(Path::new(&one.name)) => unread.push(format!("process {} ({}): {err}", one.pid, one.name)),
                    Err(_) => {}
                }
            }
            at += 1;
        }
        if unread.is_empty() { Ok(()) } else { Err(unread.join(", ")) }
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
    pub fn end(mut self, machine: &dyn Machine) -> Result<(), Failed> {
        let pid = self.pid();
        end(&self.members[0]).map_err(|why| Failed {
            why: format!("The Ragon web server (process {pid}) still runs: {why}. Run `ragon web stop` again from a shell that may end it (an elevated one when the server runs elevated)."),
            ended: false,
        })?;
        let record = self.record.remove(&self.state, machine);
        // What it started in its last moments too.
        let listed = self.gather(machine);
        let mut stuck: Vec<String> = self.members[1..].iter().filter_map(|member| end(member).err().map(|why| format!("process {} ({why})", member.pid))).collect();
        stuck.extend(listed.err());
        let mut why = Vec::new();
        if !stuck.is_empty() {
            why.push(format!("what it started still runs or cannot be looked at: {}", stuck.join(", ")));
        }
        why.extend(record.err());
        if why.is_empty() { Ok(()) } else { Err(Failed { why: format!("The Ragon web server has ended, but {}", why.join("; and ")), ended: true }) }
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
    /// Why nobody can say whether its program is one of the folder.
    pub unknown: Option<String>,
}

/// A held process and the real place of its program, or why that is unknown.
struct Seen {
    pid: u32,
    facts: Facts,
    place: Result<PathBuf, String>,
    held: Box<dyn Held>,
}

/// The account of a process whose account cannot be read.
const UNREAD: &str = "an account that cannot be read";

/// What runs from below `root` besides `known` (the page), the processes `services` of the service
/// manager with what they started, and this program (`own`) with what started it. One that nobody may
/// look at is among them, unless the list names a program that the folder does not have, and so is every one
/// whose program has a path that leads nobody knows where.
pub fn others(root: &Path, known: &[u32], services: &dyn Fn() -> io::Result<Vec<u32>>, own: u32, machine: &dyn Machine) -> io::Result<Vec<Other>> {
    let (root, account) = (machine.resolved(root)?, machine.account()?);
    // Held together, so that no number changes hands between the looks at them.
    let mut all: Vec<Seen> = Vec::new();
    let mut unread = Vec::new();
    for one in machine.processes()? {
        match machine.hold(one.pid) {
            Ok(None) => {}
            Ok(Some(held)) => match held.facts() {
                // Windows' own processes have a name instead of a path ("Registry").
                Ok(facts) if last(&plain(&facts.image)).0.is_empty() => unread.push(one),
                Ok(facts) => all.push(Seen { pid: one.pid, place: place(&facts.image, machine), facts, held }),
                Err(_) if held.gone() => {}
                Err(_) => unread.push(one),
            },
            Err(_) => unread.push(one),
        }
    }
    let of = |pid: u32| all.iter().find(|one| one.pid == pid);
    let mut left: Vec<u32> = known.to_vec();
    // Asked now: a number that the service manager gives while its process is held is that one's.
    let mut next: Vec<u32> = services()?.into_iter().filter(|pid| *pid != 0).collect();
    while let Some(pid) = next.pop() {
        left.push(pid);
        if let Some(service) = of(pid) {
            next.extend(all.iter().filter(|one| one.facts.parent == pid && one.facts.started >= service.facts.started && !left.contains(&one.pid)).map(|one| one.pid));
        }
    }
    let mut at = of(own);
    left.push(own);
    while let Some(one) = at {
        at = of(one.facts.parent).filter(|parent| parent.facts.started <= one.facts.started && !left.contains(&parent.pid));
        left.extend(at.map(|parent| parent.pid));
    }
    let mut found: Vec<Other> = all
        .iter()
        .filter(|one| one.place.as_ref().map_or(true, |image| under(image, &root)) && !left.contains(&one.pid) && !one.held.gone())
        .map(|one| Other {
            pid: one.pid,
            image: one.place.as_ref().unwrap_or(&one.facts.image).clone(),
            owner: (one.facts.owner != account).then(|| if one.facts.owner.is_empty() { UNREAD.into() } else { machine.name(&one.facts.owner) }),
            unknown: one.place.as_ref().err().cloned(),
        })
        .collect();
    unread.retain(|one| !left.contains(&one.pid));
    if !unread.is_empty() {
        let programs = machine.programs(&root)?;
        let ours = |name: &str| is_ragon(Path::new(name)) || programs.contains(&name.to_lowercase());
        found.extend(unread.into_iter().filter(|one| ours(&one.name)).map(|one| Other { pid: one.pid, image: one.name.into(), owner: Some(UNREAD.into()), unknown: None }));
    }
    Ok(found)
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
    /// The real place of its program; None when there is no such program any more, so that it starts nothing.
    pub ragon: Option<PathBuf>,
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

    /// What it serves, when it is what `ragon web start` writes for `account`; None for any other, and for
    /// one whose program has a path that leads nobody knows where.
    pub fn serves(&self, account: &str, machine: &dyn Machine) -> Option<Serves> {
        if self.owner != account || !self.execute.eq_ignore_ascii_case("conhost.exe") {
            return None;
        }
        let words = words(&self.arguments);
        let mut words = words.iter().map(String::as_str);
        if words.next() != Some("--headless") {
            return None;
        }
        let program = Path::new(words.next()?);
        let ragon = match machine.resolved(program) {
            Ok(real) => Some(real),
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        if !is_ragon(ragon.as_deref().unwrap_or(program)) || words.next() != Some("web") || words.next() != Some("serve") {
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
    found: Found,
    task: Option<Task>,
}

impl Running {
    /// `task`: the name of this account's task; None when the home is not the one it serves.
    pub fn look(state: &Path, task: Option<&str>, machine: &dyn Machine, shell: Shell) -> Result<Self, String> {
        let found = find(state, machine).map_err(|refusal| refusal.why)?;
        let Some(name) = task else { return Ok(Self { found, task: None }) };
        let account = machine.account().map_err(|err| format!("Could not read this account: {err}"))?;
        let task = Task::read(name, shell)?;
        if let Some(task) = &task
            && task.serves(&account, machine).is_none()
        {
            return Err(format!(
                "Nothing was stopped: the task \"{name}\" is not known to be the one `ragon web start` writes for this account. Look at it in the Task Scheduler; to remove it: schtasks /Delete /TN \"{name}\""
            ));
        }
        Ok(Self { found, task })
    }

    /// Removes the task; false when there was none.
    pub fn remove_task(&self, shell: Shell) -> Result<bool, String> {
        self.task.as_ref().map_or(Ok(false), |task| task.remove(shell).map(|()| true))
    }

    /// Ends the server that was looked at; false when none ran. The record of one that is gone goes too.
    pub fn end(self, state: &Path, machine: &dyn Machine) -> Result<bool, String> {
        match self.found {
            Found::Server(server) => server.end(machine).map(|()| true).map_err(|failed| failed.why),
            Found::Stale(record) => match record.remove(state, machine) {
                Ok(()) => Ok(false),
                Err(why) => Err(format!("The Ragon web server is not running, but {why}")),
            },
            Found::Nothing => Ok(false),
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
pub(crate) mod tests;
