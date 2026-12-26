use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use super::*;

pub const ME: &str = "S-1-5-21-1-2-3-1001";
pub const OTHER: &str = "S-1-5-21-1-2-3-1002";
pub const NODE: &str = r"C:\Program Files\Ragon\current\bin\ragon.exe";
pub const CLIENT: &str = r"C:\Users\u\AppData\Local\Programs\Ragon\bin\ragon.exe";
/// The node's program through a link that Windows runs it from and that cannot be followed.
pub const ALIAS: &str = r"C:\Alias\bin\ragon.exe";

#[derive(Clone)]
pub struct Program {
    pub facts: Facts,
    /// Nobody may look at it.
    pub closed: bool,
    /// This account may not end it.
    pub kept: bool,
    pub gone: Rc<Cell<bool>>,
}

/// A machine whose processes are a list; `ended` names those that were ended, in order.
#[derive(Default)]
pub struct Fake {
    pub programs: RefCell<BTreeMap<u32, Program>>,
    pub answers: Cell<Option<Answer>>,
    pub ended: Rc<RefCell<Vec<u32>>>,
    /// Who listens on which port of this machine.
    pub listens: RefCell<Vec<(u32, u16)>>,
    /// Windows does not say who listens.
    pub unlisted: Cell<bool>,
    /// The parents a process list named that is older than what runs now.
    pub listed: RefCell<BTreeMap<u32, u32>>,
    /// The number of a program that has ended is another program's at once.
    pub reused: Cell<bool>,
    /// What starts just before the first process ends.
    pub late: RefCell<BTreeMap<u32, Program>>,
    /// The records that other servers write: just before the record is moved aside, and just after it.
    pub writers: RefCell<Vec<&'static str>>,
    /// A file that was moved aside cannot be given its name again.
    pub stuck: Cell<bool>,
}

struct Open {
    pid: u32,
    program: Program,
    ended: Rc<RefCell<Vec<u32>>>,
}

impl Held for Open {
    fn facts(&self) -> io::Result<Facts> {
        if self.program.closed { Err(io::Error::other("Access is denied.")) } else { Ok(self.program.facts.clone()) }
    }
    fn gone(&self) -> bool {
        self.program.gone.get()
    }
    fn end(&self, _wait: Duration) -> io::Result<()> {
        if self.program.kept {
            return Err(io::Error::other("Access is denied."));
        }
        self.program.gone.set(true);
        self.ended.borrow_mut().push(self.pid);
        Ok(())
    }
}

impl Machine for Fake {
    fn hold(&self, pid: u32) -> io::Result<Option<Box<dyn Held>>> {
        let programs = self.programs.borrow();
        let Some(program) = programs.get(&pid) else { return Ok(None) };
        if program.gone.get() {
            let facts = Facts { started: program.facts.started + 1_000, image: r"C:\Tools\other.exe".into(), ..program.facts.clone() };
            let next = Program { facts, gone: Rc::default(), ..program.clone() };
            return Ok(self.reused.get().then(|| Box::new(Open { pid, program: next, ended: self.ended.clone() }) as Box<dyn Held>));
        }
        Ok(Some(Box::new(Open { pid, program: program.clone(), ended: self.ended.clone() })))
    }
    fn processes(&self) -> io::Result<Vec<Listed>> {
        if !self.ended.borrow().is_empty() {
            self.programs.borrow_mut().append(&mut self.late.borrow_mut());
        }
        let programs = self.programs.borrow();
        let running = programs.iter().filter(|(_, program)| !program.gone.get());
        Ok(running
            .map(|(pid, program)| Listed {
                pid: *pid,
                parent: self.listed.borrow().get(pid).copied().unwrap_or(program.facts.parent),
                started: program.facts.started,
                name: last(&program.facts.image.to_string_lossy()).1.to_string(),
            })
            .collect())
    }
    fn account(&self) -> io::Result<String> {
        Ok(ME.into())
    }
    fn name(&self, account: &str) -> String {
        if account == OTHER { r"PC\other".into() } else { account.into() }
    }
    /// The junction on the machine's PATH leads to the node's folder.
    fn resolved(&self, path: &Path) -> io::Result<PathBuf> {
        let text = path.to_string_lossy();
        if text.starts_with(r"C:\Alias") {
            return Err(io::Error::other("Access is denied."));
        }
        // A name without a folder ("Registry") is no file either.
        if text.starts_with(r"C:\Gone") || !text.contains(['\\', '/']) {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(text.strip_prefix(r"C:\Ragon\bin").map_or(path.to_path_buf(), |rest| format!(r"C:\Program Files\Ragon\current\bin{rest}").into()))
    }
    fn move_aside(&self, record: &Path, taken: &Path) -> io::Result<()> {
        let mut writers = self.writers.borrow_mut().drain(..).collect::<Vec<_>>().into_iter();
        if let Some(text) = writers.next() {
            std::fs::write(record, text)?;
        }
        std::fs::rename(record, taken)?;
        writers.next().map_or(Ok(()), |text| std::fs::write(record, text))
    }
    fn put_back(&self, taken: &Path, record: &Path) -> io::Result<()> {
        if self.stuck.get() { Err(io::Error::other("The disk is full.")) } else { std::fs::hard_link(taken, record) }
    }
    fn listens(&self, pid: u32, port: u16) -> io::Result<bool> {
        if self.unlisted.get() { Err(io::Error::other("no table")) } else { Ok(self.listens.borrow().contains(&(pid, port))) }
    }
    fn answers(&self, _state: &Path, _port: u16) -> Option<Answer> {
        self.answers.get()
    }
    fn programs(&self, _root: &Path) -> io::Result<BTreeSet<String>> {
        Ok(["ragon.exe", "ragon-serve.exe"].map(String::from).into())
    }
}

impl Fake {
    pub fn add(&self, pid: u32, parent: u32, image: &str, owner: &str, started: u64) {
        let facts = Facts { started, parent, owner: owner.into(), image: image.into() };
        self.programs.borrow_mut().insert(pid, Program { facts, closed: false, kept: false, gone: Rc::default() });
    }
    pub fn change(&self, pid: u32, change: impl FnOnce(&mut Program)) {
        change(self.programs.borrow_mut().get_mut(&pid).unwrap());
    }
    pub fn runs(&self, pid: u32) -> bool {
        self.programs.borrow().get(&pid).is_some_and(|program| !program.gone.get())
    }
}

/// The answer of a server that names itself.
pub fn named(pid: u32) -> Option<Answer> {
    Some(Answer { status: 200, pid: Some(pid) })
}

/// A state folder with a record; `started` as this version writes it, None as an earlier one did.
pub fn state(pid: u32, started: Option<u64>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let record = serde_json::json!({"pid": pid, "port": 3101, "lan": true, "started": started.map(|time| time.to_string())});
    std::fs::write(dir.path().join("server.json"), record.to_string()).unwrap();
    dir
}

/// A state folder with the record that v0.9.11.1 writes (`serve_command` there): no start time.
pub fn released(pid: u32) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(r#"{{"https_urls":["https://pc.local:3101/"],"lan":true,"pid":{pid},"port":3101,"urls":["http://127.0.0.1:3101/","http://pc.local:3101/"]}}"#);
    std::fs::write(dir.path().join("server.json"), text).unwrap();
    dir
}

/// Now, in Windows' count.
fn now() -> u64 {
    TO_1970 + u64::try_from(std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() / 100).unwrap()
}

fn stop(state: &Path, machine: &Fake) -> Result<bool, String> {
    let shell = |_: &str| -> Result<String, String> { panic!("no task is asked about") };
    Running::look(state, None, machine, &shell)?.end(state, machine)
}

/// The state folder keeps its record, and nothing was ended.
fn refused(dir: &tempfile::TempDir, machine: &Fake) -> String {
    let why = stop(dir.path(), machine).unwrap_err();
    assert!(dir.path().join("server.json").is_file(), "the record went: {why}");
    assert!(machine.ended.borrow().is_empty(), "{:?} ended: {why}", machine.ended.borrow());
    why
}

#[test]
fn the_server_of_the_record_ends_with_what_it_started_and_nothing_else() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    machine.add(10, 1, NODE, ME, 500);
    machine.add(11, 10, NODE, ME, 510); // its agent's server
    machine.add(12, 11, NODE, ME, 520); // what that one started
    // A session's shell, and what runs in it: another home's server too.
    machine.add(20, 12, r"C:\Windows\System32\cmd.exe", ME, 530);
    machine.add(21, 20, NODE, ME, 540);
    // Its parent's number was another program's when it started.
    machine.add(30, 10, NODE, ME, 400);
    // Another account's, and another folder's.
    machine.add(31, 10, NODE, OTHER, 550);
    machine.add(32, 10, CLIENT, ME, 550);
    // Another home's server beside it.
    machine.add(40, 1, NODE, ME, 505);
    assert_eq!(stop(dir.path(), &machine), Ok(true));
    assert_eq!(*machine.ended.borrow(), [10, 11, 12]);
    assert!([20, 21, 30, 31, 32, 40].iter().all(|pid| machine.runs(*pid)));
    assert!(!dir.path().join("server.json").exists());
}

#[test]
fn a_number_that_was_given_out_again_is_nobody_s_to_end() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    // The same program of the same account, started at another time: another home's server.
    machine.add(10, 1, NODE, ME, 900);
    assert_eq!(stop(dir.path(), &machine), Ok(false));
    assert!(machine.runs(10));
    assert!(!dir.path().join("server.json").exists(), "the record of a server that is gone");
}

#[test]
fn another_account_s_server_is_named_with_the_command_its_owner_runs() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    machine.add(10, 1, NODE, OTHER, 500);
    let why = refused(&dir, &machine);
    assert!(why.contains(r"is run by PC\other") && why.contains(r"Run `ragon web stop` as PC\other"), "{why}");
}

#[test]
fn a_process_that_is_not_ragon_or_cannot_be_looked_at_is_left_alone() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    machine.add(10, 1, r"C:\Tools\notragon.exe", ME, 500);
    assert!(refused(&dir, &machine).contains("which is not ragon.exe"));
    machine.change(10, |program| program.closed = true);
    let why = refused(&dir, &machine);
    assert!(why.contains("cannot be looked at (Access is denied.)") && why.contains("`ragon web status`"), "{why}");
    // The list of processes says that it started at another time: that server is gone.
    machine.change(10, |program| program.facts.started = 900);
    assert_eq!(stop(dir.path(), &machine), Ok(false));
    assert!(machine.runs(10));
}

#[test]
fn a_client_s_program_that_an_update_moved_aside_is_still_the_server() {
    for name in ["ragon.exe.old", "ragon.exe.2.old"] {
        let (dir, machine) = (state(10, Some(500)), Fake::default());
        machine.add(10, 1, &CLIENT.replace("ragon.exe", name), ME, 500);
        assert_eq!(stop(dir.path(), &machine), Ok(true), "{name}");
    }
}

/// The record of an earlier version says no time. The process that had the number when the record was
/// written and listens on its port is the server.
#[test]
fn a_record_without_a_time_is_proven_by_the_process_that_listens() {
    let (dir, machine) = (state(10, None), Fake::default());
    machine.add(10, 1, NODE, ME, 500);
    machine.listens.borrow_mut().push((10, 3101));
    assert_eq!(stop(dir.path(), &machine), Ok(true));
    assert_eq!(*machine.ended.borrow(), [10]);
}

#[test]
fn a_record_without_a_time_that_nothing_proves_stays_with_its_process() {
    let (dir, machine) = (state(10, None), Fake::default());
    machine.add(10, 1, NODE, ME, 500);
    let why = refused(&dir, &machine);
    assert!(why.contains("could not be proven to be it") && why.contains("`ragon web stop`") && why.contains("delete "), "{why}");
    // Another server answers on the port.
    machine.answers.set(named(77));
    machine.listens.borrow_mut().push((77, 3101));
    refused(&dir, &machine);
    // It listens on another port; nobody says who listens.
    *machine.listens.borrow_mut() = vec![(10, 3102)];
    refused(&dir, &machine);
    machine.unlisted.set(true);
    assert!(refused(&dir, &machine).contains("who listens on port 3101 cannot be read (no table)"));
    machine.unlisted.set(false);
    // One that listens and is another account's is still not ours.
    *machine.listens.borrow_mut() = vec![(10, 3101)];
    machine.change(10, |program| program.facts.owner = OTHER.into());
    refused(&dir, &machine);
}

#[test]
fn a_process_younger_than_a_record_without_a_time_did_not_write_it() {
    let (dir, machine) = (state(10, None), Fake::default());
    machine.add(10, 1, NODE, ME, now() + 1_000_000_000);
    assert_eq!(stop(dir.path(), &machine), Ok(false));
    assert!(machine.runs(10) && !dir.path().join("server.json").exists());
    // The clock was set back while the server ran: it listens, so it may be the one.
    let dir = state(10, None);
    machine.listens.borrow_mut().push((10, 3101));
    refused(&dir, &machine);
    // The same for one that nobody may look at: only the list says when it started.
    machine.change(10, |program| program.closed = true);
    refused(&dir, &machine);
    machine.listens.borrow_mut().clear();
    assert_eq!(stop(dir.path(), &machine), Ok(false));
}

/// Windows refuses (an elevated server, a shell that is not) while the server runs: the record stays,
/// so a later stop still finds the process (#3737).
#[test]
fn a_stop_that_cannot_end_the_server_keeps_its_record() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    machine.add(10, 1, NODE, ME, 500);
    machine.change(10, |program| program.kept = true);
    let why = refused(&dir, &machine);
    assert!(why.contains("process 10") && why.contains("Access is denied") && why.contains("an elevated one"), "{why}");
    // From a shell that may, the same record serves.
    machine.change(10, |program| program.kept = false);
    assert_eq!(stop(dir.path(), &machine), Ok(true));
    assert!(!dir.path().join("server.json").exists());
}

#[test]
fn a_child_that_does_not_end_is_named() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    machine.add(10, 1, NODE, ME, 500);
    machine.add(11, 10, NODE, ME, 510);
    machine.change(11, |program| program.kept = true);
    let why = stop(dir.path(), &machine).unwrap_err();
    assert!(why.contains("has ended") && why.contains("process 11 (Access is denied.)"), "{why}");
}

#[test]
fn only_what_nobody_answers_for_is_another_program_of_the_folder() {
    let machine = Fake::default();
    machine.add(4, 0, r"C:\Windows\services.exe", "S-1-5-18", 1);
    machine.add(10, 4, NODE, "S-1-5-80-1", 100); // the node's service
    machine.add(11, 10, r"C:\Program Files\Ragon\current\engine\ragon-serve.exe", "S-1-5-80-1", 110);
    machine.add(12, 10, NODE, ME, 50); // older than the service: not started by it
    machine.add(20, 1, r"C:\Ragon\bin\ragon.exe", ME, 200); // the page, through the junction
    machine.add(30, 1, NODE, ME, 300); // a session, from which this program was started
    machine.add(31, 30, CLIENT, ME, 310);
    machine.add(40, 1, NODE, OTHER, 400);
    machine.add(41, 1, CLIENT, ME, 410);
    machine.add(42, 1, r"C:\Program Files\RagonX\ragon.exe", ME, 420);
    machine.add(43, 1, NODE, "", 430); // its account cannot be read
    // Nobody may look at these: a program of the node, Windows' own, and one of the page.
    for (pid, image) in [(44, r"C:\x\Ragon-Serve.exe"), (45, "Registry"), (46, "Memory Compression"), (47, r"C:\x\svchost.exe"), (48, "")] {
        machine.add(pid, 1, image, "", 440);
        machine.change(pid, |program| program.closed = true);
    }
    let found = others(Path::new(r"C:\Program Files\Ragon"), &[20], &|| Ok(vec![10, 0]), 31, &machine).unwrap();
    let found: Vec<(u32, Option<&str>)> = found.iter().map(|other| (other.pid, other.owner.as_deref())).collect();
    assert_eq!(found, [(12, None), (40, Some(r"PC\other")), (43, Some("an account that cannot be read")), (44, Some("an account that cannot be read"))]);
}

#[test]
fn a_server_whose_account_cannot_be_read_is_left_alone() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    machine.add(10, 1, NODE, "", 500);
    let why = refused(&dir, &machine);
    assert!(why.contains("Process 10") && why.contains("an account that cannot be read") && why.contains("`ragon web stop`"), "{why}");
}

/// The rule reads what `ragon web start` writes. The line is the one that `Test-NodeProcesses` of
/// tests/windows/install-node.tests.ps1 gives the installer's rule.
#[test]
fn the_task_that_web_start_writes_is_the_page_s() {
    let log = Path::new(r"C:\Users\u v\.ragon\web\web.log");
    let between = |text: &str, tag: &str| text.split_once(&format!("<{tag}>")).unwrap().1.split_once(&format!("</{tag}>")).unwrap().0.to_string();
    for (lan, port, line) in [
        (true, 3101, r#"--headless "C:\Program Files\Ragon\current\bin\ragon.exe" web serve --lan --port 3101 --log "C:\Users\u v\.ragon\web\web.log""#),
        (false, crate::server::DEFAULT_PORT, r#"--headless "C:\Program Files\Ragon\current\bin\ragon.exe" web serve --log "C:\Users\u v\.ragon\web\web.log""#),
    ] {
        let xml = crate::cli::windows_task(Path::new(NODE), &crate::cli::windows_serve_args(lan, port, log), r"PC\u");
        let (execute, arguments) = (between(&xml, "Command"), between(&xml, "Arguments"));
        assert_eq!(arguments, line);
        let text = task(ME, &execute, &arguments);
        let read = Task::read("Ragon web (PC u)", &|_| Ok(text.clone())).unwrap().unwrap();
        assert_eq!(read.serves(ME, &Fake::default()), Some(Serves { ragon: Some(NODE.into()), lan, port }));
    }
}

pub fn task(owner: &str, execute: &str, arguments: &str) -> String {
    serde_json::json!({"name": "Ragon web (PC u)", "owner": owner, "execute": execute, "arguments": arguments, "mark": "AB-CD"}).to_string()
}

#[test]
fn a_task_is_the_page_s_only_with_its_account_and_its_whole_action() {
    let machine = Fake::default();
    let serves = |owner: &str, execute: &str, arguments: &str| {
        let text = task(owner, execute, arguments);
        Task::read("Ragon web (PC u)", &|_| Ok(text.clone())).unwrap().unwrap().serves(ME, &machine)
    };
    let page = |rest: &str| format!(r#"--headless "{NODE}" web serve{rest}"#);
    let node = |lan, port| Some(Serves { ragon: Some(NODE.into()), lan, port });
    assert_eq!(serves(ME, "conhost.exe", &page(r#" --lan --port 3101 --log "C:\Users\u v\.ragon\web\web.log""#)), node(true, 3101));
    assert_eq!(serves(ME, "conhost.exe", r"--headless C:\Ragon\bin\ragon.exe web serve"), node(false, crate::server::DEFAULT_PORT));
    assert_eq!(serves(OTHER, "conhost.exe", &page("")), None, "another account's");
    assert_eq!(serves("", "conhost.exe", &page("")), None, "of no one account");
    assert_eq!(serves(ME, "cmd.exe", &page("")), None);
    assert_eq!(serves(ME, "", ""), None, "more than one action");
    // One whose program is gone starts nothing; one whose program may be anywhere is not known to be the page's.
    let gone = Serves { ragon: None, lan: false, port: crate::server::DEFAULT_PORT };
    assert_eq!(serves(ME, "conhost.exe", r"--headless C:\Gone\ragon.exe web serve"), Some(gone));
    assert_eq!(serves(ME, "conhost.exe", r"--headless C:\Gone\backup.exe web serve"), None);
    assert_eq!(serves(ME, "conhost.exe", &format!("--headless {ALIAS} web serve")), None);
    // The folder's name in an argument is not enough.
    assert_eq!(serves(ME, "conhost.exe", &format!(r#"--headless C:\Tools\backup.exe "{NODE}" web serve"#)), None);
    assert_eq!(serves(ME, "conhost.exe", &page(" --port")), None);
    assert_eq!(serves(ME, "conhost.exe", &page(" --other")), None);
    assert_eq!(serves(ME, "conhost.exe", &format!(r#"--headless "{NODE}" web status"#)), None);
}

#[test]
fn a_task_that_is_not_the_page_s_stops_nothing() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    machine.add(10, 1, NODE, ME, 500);
    let foreign = task(OTHER, "conhost.exe", &format!(r#"--headless "{NODE}" web serve"#));
    let why = Running::look(dir.path(), Some("Ragon web (PC u)"), &machine, &|_| Ok(foreign.clone())).err().unwrap();
    assert!(why.contains("Nothing was stopped") && why.contains("schtasks /Delete /TN \"Ragon web (PC u)\""), "{why}");
    assert!(machine.runs(10) && dir.path().join("server.json").is_file());
}

#[test]
fn a_task_is_removed_and_started_only_as_it_was_read() {
    let ran = RefCell::new(Vec::new());
    let text = task(ME, "conhost.exe", "").replace("(PC u)", "(PC u's)");
    let shell = |script: &str| {
        ran.borrow_mut().push(script.to_string());
        Ok(text.clone())
    };
    let task = Task::read("Ragon web (PC u's)", &shell).unwrap().unwrap();
    task.remove(&shell).unwrap();
    task.run(&shell).unwrap();
    let ran = ran.into_inner();
    assert!(ran.iter().all(|script| script.contains("$_.Name -eq 'Ragon web (PC u''s)'")), "{ran:?}");
    for (script, call) in [(&ran[1], "$f.DeleteTask($t.Name, 0)"), (&ran[2], "[void]$t.Run($null)")] {
        assert!(script.contains("$m -ne 'AB-CD'") && script.ends_with(call), "{script}");
    }
    let why = task.remove(&|_| Err("Access is denied.".into())).unwrap_err();
    assert_eq!(why, "the task \"Ragon web (PC u's)\": Access is denied.");
    assert_eq!(Task::read("x", &|_| Ok("null\r\n".into())), Ok(None));
}

#[test]
fn a_command_line_is_read_back_into_the_words_it_was_written_from() {
    use ragon_automations_sched::service::windows_quote;
    for words_in in [vec![r"C:\Program Files\R\ragon.exe", "web", "serve"], vec![r"C:\a b\", r#"say "x""#, "", r"\\host\share"]] {
        let line: Vec<String> = words_in.iter().map(|word| windows_quote(word)).collect();
        assert_eq!(words(&line.join(" ")), words_in);
    }
}

/// The page of v0.9.11.1. On a second computer of the home its port sends everybody to the primary or
/// says that the primary is not found, so nothing there names the process.
#[test]
fn the_released_page_is_stopped_whatever_its_port_answers() {
    for says in [named(10), Some(Answer { status: 307, pid: None }), None] {
        let (dir, machine) = (released(10), Fake::default());
        machine.add(10, 1, NODE, ME, 500);
        machine.add(11, 10, NODE, ME, 510);
        machine.listens.borrow_mut().push((10, 3101));
        machine.answers.set(says);
        assert_eq!(stop(dir.path(), &machine), Ok(true), "{says:?}");
        assert_eq!(*machine.ended.borrow(), [10, 11]);
        assert!(!dir.path().join("server.json").exists());
    }
}

/// Another program on the port can say any number.
#[test]
fn an_answer_that_names_the_process_does_not_prove_it() {
    let (dir, machine) = (released(10), Fake::default());
    machine.add(10, 1, NODE, ME, 500);
    machine.add(77, 1, CLIENT, ME, 400);
    machine.listens.borrow_mut().push((77, 3101));
    machine.answers.set(named(10));
    let why = refused(&dir, &machine);
    assert!(why.contains("could not be proven to be it"), "{why}");
}

/// A page that starts between the look and the end has a record of its own.
#[test]
fn a_record_written_after_the_look_stays() {
    let shell = |_: &str| -> Result<String, String> { panic!("no task is asked about") };
    let next = r#"{"pid": 50, "port": 3101, "lan": true, "started": "900"}"#;
    for before in [None, Some(r#"{"pid": 10, "port": 3101, "lan": true, "started": "500"}"#)] {
        let (dir, machine) = (tempfile::tempdir().unwrap(), Fake::default());
        let file = dir.path().join("server.json");
        if let Some(text) = before {
            std::fs::write(&file, text).unwrap();
        }
        let running = Running::look(dir.path(), None, &machine, &shell).unwrap();
        machine.add(50, 1, NODE, ME, 900);
        std::fs::write(&file, next).unwrap();
        assert_eq!(running.end(dir.path(), &machine), Ok(false));
        assert_eq!(std::fs::read_to_string(&file).ok().as_deref(), Some(next), "{before:?}");
        assert!(machine.runs(50));
    }
}

#[test]
fn a_record_that_cannot_be_read_stops_nothing() {
    for text in ["", "{\"pid\": 10", "[]", r#"{"port": 3101}"#, r#"{"pid": "10", "port": 3101}"#, r#"{"pid": 10, "port": 3101, "started": "soon"}"#, r#"{"pid": 10, "port": 3101, "started": 500}"#] {
        let (dir, machine) = (tempfile::tempdir().unwrap(), Fake::default());
        machine.add(10, 1, NODE, ME, 500);
        std::fs::write(dir.path().join("server.json"), text).unwrap();
        let shell = |_: &str| -> Result<String, String> { panic!("the task is asked about") };
        let why = Running::look(dir.path(), Some("Ragon web (PC u)"), &machine, &shell).err().unwrap_or_else(|| panic!("{text} was taken for no record"));
        assert!(why.contains("server.json") && why.contains("`ragon web status`"), "{why}");
        assert_eq!(std::fs::read_to_string(dir.path().join("server.json")).unwrap(), text);
    }
}

/// The list named a child of the server; the program that has the number now was started by another.
#[test]
fn a_child_that_was_replaced_after_the_list_is_left_alone() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    machine.add(10, 1, NODE, ME, 500);
    machine.add(11, 40, NODE, ME, 700);
    machine.listed.borrow_mut().insert(11, 10);
    assert_eq!(stop(dir.path(), &machine), Ok(true));
    assert_eq!(*machine.ended.borrow(), [10]);
    assert!(machine.runs(11));
}

/// This account may end the server, and cannot look at a ragon.exe the server started.
#[test]
fn a_child_that_cannot_be_looked_at_stops_nothing() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    machine.add(10, 1, NODE, ME, 500);
    machine.add(11, 10, NODE, OTHER, 510);
    machine.change(11, |program| program.closed = true);
    let why = refused(&dir, &machine);
    assert!(why.contains("process 11") && why.contains("`ragon web stop`"), "{why}");
}

/// Between the look at the file and its removal a server starts, and then another.
#[test]
fn a_record_that_takes_the_place_of_the_examined_one_is_put_back() {
    let (dir, file) = {
        let dir = state(10, Some(500));
        let file = dir.path().join("server.json");
        (dir, file)
    };
    let (record, machine) = (Record::read(dir.path()).unwrap().unwrap(), Fake::default());
    let next = r#"{"pid": 50, "started": "900"}"#;
    machine.writers.borrow_mut().push(next);
    assert_eq!(record.remove(dir.path(), &machine), Ok(()));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), next);
    // Nothing of it is left beside the record.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    // The record is another's already: it is not even moved.
    machine.writers.borrow_mut().push("moved");
    assert_eq!(record.remove(dir.path(), &machine), Ok(()));
    assert_eq!(machine.writers.take(), ["moved"]);
    // The same text written again is another record.
    std::fs::write(&file, &record.file.text).unwrap();
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(std::time::SystemTime::now() + Duration::from_secs(5)).unwrap();
    assert_eq!(record.remove(dir.path(), &machine), Ok(()));
    assert!(file.is_file());
}

/// What lies beside the record: the files that were moved aside, by their text.
fn kept(dir: &tempfile::TempDir) -> Vec<(String, String)> {
    let files = std::fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().path());
    files.filter(|path| !path.ends_with("server.json")).map(|path| (path.display().to_string(), std::fs::read_to_string(&path).unwrap())).collect()
}

/// The record of a server that is alive was moved aside and cannot get its name back: it is the only one
/// that says how to find that server.
#[test]
fn a_record_that_cannot_be_put_back_is_kept_and_the_stop_says_where() {
    let next = r#"{"pid": 50, "port": 3101, "lan": true, "started": "900"}"#;
    // The server of the examined record runs, or has ended before.
    for runs in [true, false] {
        let (dir, machine) = (state(10, Some(500)), Fake::default());
        if runs {
            machine.add(10, 1, NODE, ME, 500);
            machine.add(11, 10, NODE, ME, 510);
        }
        machine.add(50, 1, NODE, ME, 900);
        machine.writers.borrow_mut().push(next);
        machine.stuck.set(true);
        let result = stop(dir.path(), &machine);
        let kept = kept(&dir);
        assert_eq!(kept.iter().map(|file| file.1.as_str()).collect::<Vec<_>>(), [next], "{result:?}");
        let why = result.unwrap_err();
        assert!(why.contains(&kept[0].0) && why.contains("The disk is full.") && why.contains("rename it to server.json"), "{why}");
        // What the ended server started is ended all the same.
        assert_eq!(*machine.ended.borrow(), if runs { vec![10, 11] } else { vec![] });
        assert!(machine.runs(50) && !dir.path().join("server.json").exists());
    }
}

/// While the record of a second server is aside a third one writes its own: neither is lost.
#[test]
fn a_record_that_was_written_while_another_was_aside_is_not_replaced() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    machine.add(10, 1, NODE, ME, 500);
    let (second, third) = (r#"{"pid": 50, "started": "900"}"#, r#"{"pid": 60, "started": "950"}"#);
    machine.writers.borrow_mut().extend([second, third]);
    let result = stop(dir.path(), &machine);
    assert_eq!(std::fs::read_to_string(dir.path().join("server.json")).unwrap(), third);
    let kept = kept(&dir);
    assert_eq!(kept.iter().map(|file| file.1.as_str()).collect::<Vec<_>>(), [second], "{result:?}");
    let why = result.unwrap_err();
    assert!(why.contains("The later one's is there") && why.contains(&kept[0].0), "{why}");
}

/// A path that leads nobody knows where does not say that the program is ragon.exe of this or that folder.
#[test]
fn a_program_whose_real_place_cannot_be_read_stops_nothing() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    machine.add(10, 1, ALIAS, ME, 500);
    let why = refused(&dir, &machine);
    assert!(why.contains("Process 10") && why.contains(r"the real place of C:\Alias\bin\ragon.exe cannot be read: Access is denied.") && why.contains("`ragon web stop`"), "{why}");
    // The same for what the server started.
    machine.add(10, 1, NODE, ME, 500);
    machine.add(11, 10, ALIAS, ME, 510);
    let why = refused(&dir, &machine);
    assert!(why.contains("process 11") && why.contains("real place"), "{why}");
    // A session's program has another name.
    machine.add(11, 10, &ALIAS.replace("ragon.exe", "cmd.exe"), ME, 510);
    assert_eq!(stop(dir.path(), &machine), Ok(true));
    assert!(machine.runs(11));
}

/// Whatever its name: a link can give the node's program another one.
#[test]
fn a_program_that_leads_nobody_knows_where_may_be_one_of_the_folder() {
    let machine = Fake::default();
    machine.add(1, 5, &ALIAS.replace("ragon.exe", "shell.exe"), ME, 10); // this program was started from it
    machine.add(5, 0, CLIENT, ME, 5);
    machine.add(10, 4, &ALIAS.replace("ragon.exe", "service.exe"), "S-1-5-80-1", 100); // the node's service
    machine.add(20, 5, ALIAS, OTHER, 200);
    machine.add(21, 5, &ALIAS.replace("ragon.exe", "tool.exe"), ME, 210);
    machine.add(22, 5, "Registry", "S-1-5-18", 220); // Windows' own, which has no path
    let root = Path::new(r"C:\Program Files\Ragon");
    let found = others(root, &[], &|| Ok(vec![10]), 1, &machine).unwrap();
    let found: Vec<_> = found.iter().map(|other| (other.pid, other.owner.as_deref(), other.unknown.as_deref().is_some_and(|why| why.contains("Access is denied.")))).collect();
    assert_eq!(found, [(20, Some(r"PC\other"), true), (21, None, true)]);
    // Without the place of the folder nothing can be told apart.
    assert!(others(Path::new(r"C:\Alias"), &[], &|| Ok(vec![]), 1, &machine).is_err());
}

/// A session's program that nobody may look at does not keep the page from being stopped.
#[test]
fn a_hidden_program_of_a_session_is_left_alone() {
    let (dir, machine) = (state(10, Some(500)), Fake::default());
    machine.add(10, 1, NODE, ME, 500);
    machine.add(11, 10, r"C:\x\codex-command-runner.exe", OTHER, 510);
    machine.change(11, |program| program.closed = true);
    assert_eq!(stop(dir.path(), &machine), Ok(true));
    assert!(machine.runs(11));
}

/// The server starts something while it is ended: it goes too, or the person reads that it stayed.
#[test]
fn what_the_server_starts_in_its_last_moments_goes_too() {
    for (owner, closed) in [(ME, false), (OTHER, false), (ME, true)] {
        let (dir, machine) = (state(10, Some(500)), Fake::default());
        machine.add(10, 1, NODE, ME, 500);
        machine.add(12, 10, NODE, owner, 520);
        machine.change(12, |program| program.closed = closed);
        let late = machine.programs.borrow_mut().remove(&12).unwrap();
        machine.late.borrow_mut().insert(12, late);
        let result = stop(dir.path(), &machine);
        assert_eq!(machine.runs(12), owner == OTHER || closed);
        assert_eq!(result.is_err(), closed, "{result:?}");
        if let Err(why) = result {
            assert!(why.contains("has ended, but") && why.contains("process 12"), "{why}");
        }
    }
}
