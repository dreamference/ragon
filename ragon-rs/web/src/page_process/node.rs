//! The web page a user started from a Windows node's own `ragon.exe` (`ragon web start`), while
//! `ragon update` moves the node's folders. A program that runs cannot be moved, and the old one goes
//! on answering after an update, so the page is ended before and started again after (tracker #3741).
//! Only this account's own page is; whatever else runs from the folder stops the update, before it
//! changes anything, with what its owner can do. `install.ps1` does the same for the uninstall
//! (`Stop-NodeProcesses`, #3742).

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{Machine, Server, Shell, Task, find, others, plain, under, up};
use crate::server::DEFAULT_PORT;

/// The page that was ended, as it is started again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub lan: bool,
    pub port: u16,
    /// This account's task that serves the same from the node's folder, when there is one.
    pub task: Option<Task>,
}

impl Page {
    /// What starts it by hand.
    pub fn command(&self) -> String {
        let lan = if self.lan { " --lan" } else { "" };
        let port = if self.port == DEFAULT_PORT { String::new() } else { format!(" --port {}", self.port) };
        format!("ragon web start{lan}{port}")
    }
}

pub struct Node<'a> {
    /// `%ProgramFiles%\Ragon`.
    pub root: &'a Path,
    /// The web state folder of this account's home.
    pub state: &'a Path,
    /// The name of this account's task; None when the home is not the one it serves.
    pub task: Option<&'a str>,
    /// The processes of the node's services, which the service manager stops.
    pub services: &'a dyn Fn() -> io::Result<Vec<u32>>,
    /// This program.
    pub own: u32,
    pub machine: &'a dyn Machine,
    pub shell: Shell<'a>,
    /// Between two looks at something that is about to change.
    pub pause: Duration,
}

/// How often a program that is still ending is looked at, once the services were stopped.
const ENDING: usize = 5;

impl Node<'_> {
    /// The real place of the node's folder.
    fn place(&self) -> Result<PathBuf, String> {
        self.machine.resolved(self.root).map_err(|err| format!("the real place of the node's folder {} cannot be read: {err}", self.root.display()))
    }

    /// This account's page when it runs from the node's folder. An error when anything else does, or may.
    pub fn look(&self) -> Result<Option<Server>, String> {
        let root = self.place()?;
        let (server, unproven) = match find(self.state, self.machine) {
            Ok(found) => (found.server().filter(|server| under(&server.facts.image, &root)), None),
            // Its program was read, and is not the node's.
            Err(refusal) if refusal.image.as_ref().is_some_and(|image| !under(image, &root)) => (None, None),
            Err(refusal) => (None, Some(refusal)),
        };
        let unread = |err: io::Error| format!("the programs that run from {} could not be listed: {err}", self.root.display());
        let known = server.as_ref().map(Server::pids).unwrap_or_default();
        let found = others(self.root, &known, self.services, self.own, self.machine).map_err(unread)?;
        if found.is_empty() {
            return match unproven {
                // With a record that cannot be read, that nothing runs from the folder is enough.
                Some(refusal) if refusal.pid.is_some() => Err(format!("{}; then update again", refusal.why)),
                _ => Ok(server),
            };
        }
        let list: Vec<String> = found
            .iter()
            .map(|other| {
                let by = other.owner.as_ref().map(|owner| format!(", run by {owner}")).unwrap_or_default();
                let unknown = other.unknown.as_ref().map(|why| format!("; it may be one of the folder: {why}")).unwrap_or_default();
                format!("process {} ({}{by}{unknown})", other.pid, other.image.display())
            })
            .collect();
        let unproven = unproven.map(|refusal| format!(" {}.", refusal.why)).unwrap_or_default();
        Err(format!(
            "programs run from the node's folder that are not this account's web page: {}. Whoever started them closes them first (a web page: `ragon web stop` as that user); then update again.{unproven}",
            list.join(", ")
        ))
    }

    /// Ends the page; `ended` gets it once it has ended. An error when something else runs from the folder, or
    /// goes on running.
    pub fn end(&self, ended: &mut Vec<Page>) -> Result<(), String> {
        let mut looked = self.look();
        for _ in 1..ENDING {
            if looked.is_ok() {
                break;
            }
            std::thread::sleep(self.pause);
            looked = self.look();
        }
        let Some(server) = looked? else { return Ok(()) };
        let (lan, port) = (server.record.lan, server.record.port);
        // Read while the page runs; a task that cannot be read is one that does not start it again.
        let account = self.machine.account().unwrap_or_default();
        let root = self.place()?;
        let task = self.task.and_then(|name| Task::read(name, self.shell).ok().flatten()).filter(|task| {
            task.serves(&account, self.machine).is_some_and(|serves| serves.ragon.is_some_and(|ragon| under(&ragon, &root)) && serves.lan == lan && serves.port == port)
        });
        let result = server.end(self.machine);
        let page = Page { lan, port, task };
        // What the held process says: its number may be another program's by now.
        if result.as_ref().map_or_else(|failed| failed.ended, |()| true) && !ended.contains(&page) {
            ended.push(page);
        }
        result.map_err(|failed| failed.why)
    }

    /// Starts the page again through its user's task, which gives it that user's own rights, never the
    /// update's; the line for the person. It counts as started only when this home's server listens and
    /// answers, with what the page had, from the version that is `current` now. `wait`: how long it has to
    /// come up.
    pub fn start(&self, page: &Page, wait: Duration) -> String {
        let command = page.command();
        let stopped = |why: String| format!("⚠️  the web page was stopped for the update and is not running{why}: start it with `{command}`");
        let Some(task) = &page.task else { return stopped(String::new()) };
        if let Err(why) = task.run(self.shell) {
            return stopped(format!(" ({why})"));
        }
        let current: PathBuf = ["current", "bin", "ragon.exe"].iter().fold(self.root.to_path_buf(), |path, part| path.join(part));
        let until = Instant::now() + wait;
        loop {
            let same = |server: &Server| self.machine.resolved(&current).is_ok_and(|real| plain(&real) == plain(&server.facts.image)) && server.record.lan == page.lan;
            if up(self.state, page.port, self.machine).as_ref().is_some_and(same) {
                return "✅ started the web page again".to_string();
            }
            // A task of a user who is not signed in at the screen starts nothing and reports no error.
            if Instant::now() >= until {
                return format!(
                    "⚠️  the web page was stopped for the update, and whether it runs again could not be confirmed: look with `ragon web status`, and start it with `{command}`"
                );
            }
            std::thread::sleep(self.pause);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::super::Answer;
    use super::super::tests::{ALIAS, CLIENT, Fake, ME, NODE, OTHER, named, released, state, task};
    use super::*;

    const ROOT: &str = r"C:\Program Files\Ragon";

    fn with<T>(dir: &tempfile::TempDir, machine: &Fake, shell: Shell, work: impl FnOnce(&Node) -> T) -> T {
        let services = || Ok(vec![90]);
        work(&Node { root: Path::new(ROOT), state: dir.path(), task: Some("Ragon web (PC u)"), services: &services, own: 1, machine, shell, pause: Duration::ZERO })
    }

    /// The task that serves what the record of [`state`] says.
    fn own_task() -> String {
        task(ME, "conhost.exe", &format!(r#"--headless "{NODE}" web serve --lan --port 3101 --log C:\w.log"#))
    }

    fn page(task: Option<&str>) -> Page {
        Page { lan: true, port: 3101, task: task.map(|text| serde_json::from_str(text).unwrap()) }
    }

    #[test]
    fn this_account_s_page_is_ended_and_kept_for_later() {
        let (dir, machine) = (state(10, Some(500)), Fake::default());
        machine.add(10, 5, NODE, ME, 500);
        machine.add(11, 10, NODE, ME, 510);
        machine.add(90, 4, NODE, "S-1-5-80-1", 50);
        machine.add(91, 90, r"C:\Program Files\Ragon\current\engine\ragon-serve.exe", "S-1-5-80-1", 60);
        let mut ended = Vec::new();
        let text = own_task();
        with(&dir, &machine, &|_| Ok(text.clone()), |node| node.end(&mut ended)).unwrap();
        assert_eq!(ended, [page(Some(&text))]);
        assert_eq!(*machine.ended.borrow(), [10, 11]);
        assert_eq!(ended[0].command(), "ragon web start --lan --port 3101");
    }

    #[test]
    fn a_page_that_runs_from_another_folder_is_not_the_node_s() {
        let (dir, machine) = (state(10, Some(500)), Fake::default());
        machine.add(10, 5, CLIENT, ME, 500);
        let mut ended = Vec::new();
        with(&dir, &machine, &|_| panic!("no task is asked about"), |node| node.end(&mut ended)).unwrap();
        assert!(ended.is_empty() && machine.runs(10));
    }

    #[test]
    fn anything_else_from_the_folder_stops_the_update_and_nothing_is_ended() {
        for (owner, says) in [(OTHER, r"process 20 (C:\Program Files\Ragon\current\bin\ragon.exe, run by PC\other)"), (ME, r"process 20 (C:\Program Files\Ragon\current\bin\ragon.exe)")] {
            let (dir, machine) = (state(10, Some(500)), Fake::default());
            machine.add(10, 5, NODE, ME, 500);
            machine.add(20, 5, r"C:\Ragon\bin\ragon.exe", owner, 600);
            let mut ended = Vec::new();
            let why = with(&dir, &machine, &|_| panic!("no task is asked about"), |node| {
                assert!(node.look().is_err());
                node.end(&mut ended)
            })
            .unwrap_err();
            assert!(why.contains(says) && why.contains("`ragon web stop` as that user"), "{why}");
            assert!(ended.is_empty() && machine.ended.borrow().is_empty());
            assert!(dir.path().join("server.json").is_file());
        }
    }

    #[test]
    fn a_record_that_proves_nothing_stops_the_update_only_when_its_process_is_the_node_s() {
        let (dir, machine) = (state(10, None), Fake::default());
        machine.add(10, 5, NODE, ME, 500);
        let why = with(&dir, &machine, &|_| panic!("no task"), |node| node.look().err()).unwrap();
        assert!(why.contains("process 10 ") && why.contains("could not be proven to be it"), "{why}");
        machine.add(10, 5, CLIENT, ME, 500);
        assert!(with(&dir, &machine, &|_| panic!("no task"), |node| node.look().unwrap().is_none()));
        assert!(machine.runs(10));
        // Nobody may look at it, and it started when the record says: under any name it may be the page.
        let (dir, machine) = (state(10, Some(500)), Fake::default());
        machine.add(10, 5, r"C:\x\other.exe", ME, 500);
        machine.change(10, |program| program.closed = true);
        let why = with(&dir, &machine, &|_| panic!("no task"), |node| node.look().err()).unwrap();
        assert!(why.contains("process 10") || why.contains("Process 10"), "{why}");
        assert!(why.contains("then update again"), "{why}");
        // Nothing runs from the folder, so a record that cannot be read is not a page of it.
        std::fs::write(dir.path().join("server.json"), "{").unwrap();
        assert!(with(&dir, &machine, &|_| panic!("no task"), |node| node.look().unwrap().is_none()));
    }

    #[test]
    fn a_task_that_serves_something_else_does_not_start_the_page() {
        let foreign = own_task().replace(ME, OTHER);
        let port = own_task().replace("3101", "3102");
        let client = task(ME, "conhost.exe", &format!(r#"--headless "{CLIENT}" web serve --lan --port 3101"#));
        for text in [foreign, port, client] {
            let (dir, machine) = (state(10, Some(500)), Fake::default());
            machine.add(10, 5, NODE, ME, 500);
            let mut ended = Vec::new();
            with(&dir, &machine, &|_| Ok(text.clone()), |node| node.end(&mut ended)).unwrap();
            assert_eq!(ended, [page(None)], "{text}");
        }
    }

    #[test]
    fn a_page_counts_as_started_only_when_it_answers_from_the_current_version() {
        let ran = RefCell::new(Vec::new());
        let shell = |script: &str| {
            ran.borrow_mut().push(script.to_string());
            Ok(String::new())
        };
        let text = own_task();
        let start = |dir: &tempfile::TempDir, machine: &Fake, page: &Page| with(dir, machine, &shell, |node| node.start(page, Duration::ZERO));
        let (dir, machine) = (state(40, Some(500)), Fake::default());
        machine.add(40, 5, NODE, ME, 500);
        machine.answers.set(named(40));
        machine.listens.borrow_mut().push((40, 3101));
        assert_eq!(start(&dir, &machine, &page(Some(&text))), "✅ started the web page again");
        assert!(ran.borrow()[0].ends_with("[void]$t.Run($null)"), "{ran:?}");

        let unsure = |said: String| assert!(said.contains("could not be confirmed") && said.contains("`ragon web status`") && said.contains("`ragon web start --lan --port 3101`"), "{said}");
        // A second computer of the home, whose page does not say its number.
        for status in [307, 403, 503] {
            machine.answers.set(Some(Answer { status, pid: None }));
            assert_eq!(start(&dir, &machine, &page(Some(&text))), "✅ started the web page again", "{status}");
        }
        for answer in [named(41), Some(Answer { status: 200, pid: None }), Some(Answer { status: 500, pid: None })] {
            machine.answers.set(answer);
            unsure(start(&dir, &machine, &page(Some(&text))));
        }
        machine.answers.set(named(40));
        *machine.listens.borrow_mut() = vec![(41, 3101)];
        unsure(start(&dir, &machine, &page(Some(&text))));
        *machine.listens.borrow_mut() = vec![(40, 3101)];

        // It does not answer; it is another version's; another page of this folder runs; none does.
        machine.answers.set(None);
        unsure(start(&dir, &machine, &page(Some(&text))));
        machine.answers.set(named(40));
        machine.add(40, 5, &NODE.replace("current", "previous"), ME, 500);
        unsure(start(&dir, &machine, &page(Some(&text))));
        machine.add(40, 5, NODE, ME, 500);
        let other = Page { lan: false, ..page(Some(&text)) };
        assert!(start(&dir, &machine, &other).contains("could not be confirmed"));
        machine.add(40, 5, NODE, OTHER, 500);
        unsure(start(&dir, &machine, &page(Some(&text))));
        unsure(start(&tempfile::tempdir().unwrap(), &machine, &page(Some(&text))));
    }

    #[test]
    fn a_page_that_no_task_starts_is_said_to_be_stopped() {
        let (dir, machine) = (state(40, Some(500)), Fake::default());
        let refused = |_: &str| Err("the task is no longer the one that was looked at".to_string());
        let said = with(&dir, &machine, &refused, |node| [node.start(&page(None), Duration::ZERO), node.start(&page(Some(&own_task())), Duration::ZERO)]);
        assert!(said[0].contains("is not running: start it with `ragon web start --lan --port 3101`"), "{said:?}");
        assert!(said[1].contains("is not running (the task \"Ragon web (PC u)\": the task is no longer"), "{said:?}");
    }

    /// The process in the record cannot be looked at, so the list of what runs from the folder does not have it.
    #[test]
    fn a_recorded_process_that_cannot_be_looked_at_stops_the_update() {
        for hidden in [false, true] {
            let (dir, machine) = (state(10, Some(500)), Fake::default());
            machine.add(10, 5, NODE, ME, 500);
            machine.change(10, |program| program.closed = true);
            // Another ragon.exe of the folder that nobody can look at, and no record of it.
            if hidden {
                std::fs::remove_file(dir.path().join("server.json")).unwrap();
            }
            let mut ended = Vec::new();
            let why = with(&dir, &machine, &|_| panic!("no task"), |node| node.look().err().or_else(|| node.end(&mut ended).err())).expect("the update went on");
            assert!(why.contains("rocess 10") && why.contains("`ragon web stop`"), "{why}");
            assert!(ended.is_empty() && machine.runs(10));
        }
    }

    /// A page that runs through a link nobody can follow may be the node's, with a record or without one.
    #[test]
    fn a_page_whose_real_place_cannot_be_read_stops_the_update() {
        for recorded in [true, false] {
            let (dir, machine) = (state(10, Some(500)), Fake::default());
            machine.add(10, 5, ALIAS, ME, 500);
            if !recorded {
                std::fs::remove_file(dir.path().join("server.json")).unwrap();
            }
            let mut ended = Vec::new();
            for end in [false, true] {
                let why = with(&dir, &machine, &|_| panic!("no task"), |node| if end { node.end(&mut ended).err() } else { node.look().err() }).expect("the update went on");
                assert!(why.contains(&format!("process 10 ({ALIAS}; it may be one of the folder: the real place of")) && why.contains("`ragon web stop`"), "{why}");
            }
            assert!(ended.is_empty() && machine.runs(10));
        }
    }

    #[test]
    fn a_node_s_folder_whose_real_place_cannot_be_read_stops_the_update() {
        let (dir, machine) = (state(10, Some(500)), Fake::default());
        machine.add(10, 5, NODE, ME, 500);
        let why = with(&dir, &machine, &|_| panic!("no task"), |node| Node { root: Path::new(r"C:\Alias"), ..*node }.look().err()).unwrap();
        assert!(why.contains(r"the real place of the node's folder C:\Alias cannot be read: Access is denied."), "{why}");
    }

    /// The page has ended, so it is started again, and the update says what it could not put back.
    #[test]
    fn a_record_that_cannot_be_put_back_stops_the_update_and_the_page_is_kept_for_later() {
        let (dir, machine) = (state(10, Some(500)), Fake::default());
        machine.add(10, 5, NODE, ME, 500);
        machine.writers.borrow_mut().push("{}");
        machine.stuck.set(true);
        let mut ended = Vec::new();
        let text = own_task();
        let why = with(&dir, &machine, &|_| Ok(text.clone()), |node| node.end(&mut ended)).unwrap_err();
        assert!(why.contains("It is kept as "), "{why}");
        assert_eq!(ended, [page(Some(&text))]);
    }

    /// Whether the page ended is what its own handle says: its number may be another program's a moment later.
    #[test]
    fn a_page_that_ended_is_kept_for_later_when_its_number_is_given_out_again() {
        for stubborn in [false, true] {
            let (dir, machine) = (state(10, Some(500)), Fake::default());
            machine.add(10, 5, NODE, ME, 500);
            machine.add(11, 10, NODE, ME, 510);
            machine.change(11, |program| program.kept = stubborn);
            machine.reused.set(true);
            let mut ended = Vec::new();
            let text = own_task();
            let result = with(&dir, &machine, &|_| Ok(text.clone()), |node| node.end(&mut ended));
            assert_eq!(result.is_err(), stubborn);
            assert_eq!(ended, [page(Some(&text))]);
        }
    }

    /// v0.9.11.1 made no task, and on a second computer its port names no process.
    #[test]
    fn the_released_page_is_ended_and_its_command_is_named() {
        for says in [named(10), Some(Answer { status: 307, pid: None }), None] {
            let (dir, machine) = (released(10), Fake::default());
            machine.add(10, 5, NODE, ME, 500);
            machine.listens.borrow_mut().push((10, 3101));
            machine.answers.set(says);
            let mut ended = Vec::new();
            with(&dir, &machine, &|_| Ok("null".into()), |node| node.end(&mut ended)).unwrap();
            assert_eq!(ended, [page(None)]);
            let said = with(&dir, &machine, &|_| panic!("no task"), |node| node.start(&ended[0], Duration::ZERO));
            assert!(said.contains("is not running: start it with `ragon web start --lan --port 3101`"), "{said}");
        }
    }
}
