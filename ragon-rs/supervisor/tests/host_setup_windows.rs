//! `ragon server setup` on a Windows PC (tracker #4441): which networks are marked Private and get the
//! model server's firewall rule, after which yes, and what happens when a network appears later. Windows
//! PowerShell and the terminal are stood in for; the record is a file in a real folder.
//! `tests/test_host_setup_windows_ps1.py` runs the script itself.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use ragon_supervisor::host_setup::{Console, Form, put_back, restore, run};
use ragon_supervisor::host_setup_windows::{WindowsNode, connected, served};
use ragon_supervisor::json::{self, Value};
use ragon_supervisor::memory_setup::{Computer, Readings};
use ragon_supervisor::network_setup_windows::Rule;

const PROGRAM: &str = r"C:\Program Files\Ragon\current\engine\ragon-serve.exe";
const RAGON: &str = r"C:\Program Files\Ragon\current\bin\ragon.exe";
const CABLE: (&str, &str) = ("11111111-1111-1111-1111-111111111111", "22222222-2222-2222-2222-222222222222");
const WIFI: (&str, &str) = ("33333333-3333-3333-3333-333333333333", "44444444-4444-4444-4444-444444444444");
const LATER: (&str, &str) = ("11111111-1111-1111-1111-111111111111", "55555555-5555-5555-5555-555555555555");

struct Link {
    id: (&'static str, &'static str),
    alias: &'static str,
    name: &'static str,
    wired: bool,
    online: bool,
    category: usize,
}

/// Windows, as its PowerShell answers the two scripts.
#[derive(Default)]
struct Windows {
    links: Vec<Link>,
    /// Name and words of the firewall rules.
    rules: Vec<(String, String)>,
    task: Option<Value>,
    /// No firewall rule can be made.
    rule_fails: bool,
    /// The task cannot be removed.
    task_stays: bool,
    writes: Vec<String>,
    /// The record at the first write.
    record_then: String,
    folder: PathBuf,
}

const CATEGORIES: [&str; 3] = ["Public", "Private", "Domain"];

fn text<'a>(request: &'a Value, key: &str) -> &'a str {
    request.get(key).and_then(Value::as_str).unwrap()
}

impl Windows {
    fn answer(&mut self, script: &str) -> Result<String, String> {
        let hex = script.lines().next().unwrap().strip_prefix("$setupInput = '").unwrap().strip_suffix('\'').unwrap();
        let bytes = (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap()).collect();
        let request = json::parse(&String::from_utf8(bytes).unwrap()).unwrap();
        let operation = text(&request, "operation").to_string();
        if ["Private", "AddRule", "TaskOn", "Public", "NoRule", "TaskOff"].contains(&operation.as_str()) {
            if self.writes.is_empty() {
                self.record_then = std::fs::read_to_string(self.folder.join("host.json")).unwrap_or_default();
            }
            self.writes.push(operation.clone());
        }
        let quoted = |said: &str| Ok(Value::str(said).to_json());
        match operation.as_str() {
            "List" => Ok(format!("[{}]", self.links.iter().filter(|link| link.online).map(|link| self.seen(link, None)).collect::<Vec<_>>().join(","))),
            "Read" => Ok(match self.link(&request) {
                Some(link) if link.online => self.seen(link, Some(text(&request, "ruleName"))),
                _ => "null".into(),
            }),
            "Private" => {
                let network = text(&request, "network").to_string();
                self.links.iter_mut().find(|link| link.id.1 == network).unwrap().category = 1;
                Ok("null".into())
            }
            "AddRule" if self.rule_fails => Err("The firewall service does not answer.".into()),
            "AddRule" => {
                let link = self.link(&request).unwrap();
                let profile = if link.category == 2 { "Domain" } else { "Private" };
                let port = request.get("port").and_then(Value::as_u64).unwrap();
                let words = format!("TCP {port} for {} on {} ({profile})", text(&request, "program"), link.alias);
                self.rules.push((text(&request, "ruleName").into(), words));
                Ok("null".into())
            }
            "Network" => match self.links.iter().find(|link| link.id.1 == text(&request, "network")) {
                Some(link) => quoted(CATEGORIES[link.category]),
                None => Ok("null".into()),
            },
            "Rule" => quoted(self.rule(text(&request, "ruleName")).unwrap_or("none")),
            "Task" => quoted(if self.task.is_some() { "on" } else { "off" }),
            "TaskOn" => {
                self.task = Some(request);
                quoted("on")
            }
            "Public" => {
                let network = text(&request, "network").to_string();
                self.links.iter_mut().find(|link| link.id.1 == network).unwrap().category = 0;
                quoted("Public")
            }
            "NoRule" => {
                let (name, words) = (text(&request, "ruleName").to_string(), text(&request, "words"));
                assert_eq!(self.rule(&name), Some(words), "only the rule that Ragon made is removed");
                self.rules.retain(|(found, _)| *found != name);
                quoted("none")
            }
            "TaskOff" if self.task_stays => Err("Access is denied.".into()),
            "TaskOff" => {
                self.task = None;
                quoted("off")
            }
            other => panic!("nothing else is asked: {other}"),
        }
    }

    fn link(&self, request: &Value) -> Option<&Link> {
        self.links.iter().find(|link| link.id == (text(request, "adapter"), text(request, "network")))
    }

    fn rule(&self, name: &str) -> Option<&str> {
        self.rules.iter().find(|(found, _)| found == name).map(|(_, words)| words.as_str())
    }

    fn seen(&self, link: &Link, rule: Option<&str>) -> String {
        let rule = rule.map_or(String::new(), |name| {
            format!(r#","elevated":true,"rule":"{}""#, if self.rule(name).is_some() { "exact" } else { "absent" })
        });
        format!(
            r#"{{"adapter":"{}","network":"{}","alias":"{}","name":"{}","wired":{},"category":{}{rule}}}"#,
            link.id.0, link.id.1, link.alias, link.name, link.wired, link.category
        )
    }
}

/// A PC whose graphics chip needs nothing of this.
struct Memory {
    readings: Readings,
    said: String,
}

impl Memory {
    fn no_advisor() -> Self {
        Self { readings: Readings { graphics_chip: Some(false), ..Readings::default() }, said: String::new() }
    }
}

impl Computer for Memory {
    fn read(&mut self) -> Readings {
        self.readings.clone()
    }
    fn record(&mut self) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn write_record(&mut self, _: Option<&str>) -> Result<(), String> {
        Err("the memory record is unwritable".into())
    }
    fn set_page_files(&mut self, _: &[String]) -> Result<(), String> {
        panic!("the memory is not set here")
    }
    fn set_graphics(&mut self, _: u64) -> Result<(), String> {
        panic!("the memory is not set here")
    }
    fn restart(&mut self) -> Result<(), String> {
        panic!("nothing here restarts the PC")
    }
    fn ask(&mut self, _: &str) -> Option<String> {
        panic!("there is one question, and it is not here")
    }
    fn say(&mut self, line: &str) {
        self.said.push_str(line);
        self.said.push('\n');
    }
    fn now(&self) -> String {
        String::new()
    }
}

struct Person {
    answer: Option<&'static str>,
    asked: usize,
    said: String,
}

impl Console for Person {
    fn ask(&mut self, _: &str) -> Option<String> {
        self.asked += 1;
        self.answer.map(String::from)
    }
    fn say(&mut self, line: &str) {
        self.said.push_str(line);
        self.said.push('\n');
    }
}

struct Pc {
    windows: Rc<RefCell<Windows>>,
    folder: PathBuf,
}

impl Pc {
    fn new(name: &str, links: Vec<Link>) -> Pc {
        let folder = std::env::temp_dir().join(format!("ragon-host-setup-windows-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let windows = Windows { links, folder: folder.clone(), ..Windows::default() };
        Pc { windows: Rc::new(RefCell::new(windows)), folder }
    }

    fn with<T>(&self, act: impl FnOnce(&mut WindowsNode<Memory, Box<dyn FnMut(&str) -> Result<String, String>>>) -> T) -> T {
        let windows = self.windows.clone();
        act(&mut WindowsNode {
            memory: Memory::no_advisor(),
            administrator: true,
            run: Box::new(move |script: &str| windows.borrow_mut().answer(script)),
            service: Rule::new("ragon-node", PROGRAM, 8000),
            program: RAGON.into(),
            folder: self.folder.clone(),
        })
    }

    fn setup(&self, form: Form, answer: Option<&'static str>) -> (i32, Person) {
        let mut person = Person { answer, asked: 0, said: String::new() };
        let code = self.with(|node| run(&form, node, &mut person));
        (code, person)
    }

    /// `server setup --restore`.
    fn restore(&self, form: Form, answer: Option<&'static str>) -> (i32, Person) {
        let mut person = Person { answer, asked: 0, said: String::new() };
        let code = self.with(|node| restore(&form, node, &mut person));
        (code, person)
    }

    /// The part of `server uninstall`, which asks nothing.
    fn uninstalled(&self) -> (bool, String) {
        let mut nobody = Person { answer: None, asked: 0, said: String::new() };
        let all = self.with(|node| put_back(node, &mut nobody));
        assert_eq!(nobody.asked, 0);
        (all, nobody.said)
    }

    /// What the scheduled task runs.
    fn connected(&self) -> (i32, String) {
        let mut nobody = Person { answer: None, asked: 0, said: String::new() };
        let code = self.with(|node| connected(node, &mut nobody));
        assert_eq!(nobody.asked, 0, "nobody is there to be asked");
        (code, nobody.said)
    }

    fn category(&self, id: (&str, &str)) -> &'static str {
        CATEGORIES[self.windows.borrow().links.iter().find(|link| link.id == id).unwrap().category]
    }

    /// The record: id, before, after.
    fn record(&self) -> Vec<[String; 3]> {
        let Ok(text) = std::fs::read_to_string(self.folder.join("host.json")) else { return Vec::new() };
        let all = json::parse(&text).unwrap();
        let rows = all.get("changes").and_then(Value::as_array).unwrap();
        rows.iter().map(|row| ["id", "before", "after"].map(|key| text_of(row, key))).collect()
    }
}

fn text_of(row: &Value, key: &str) -> String {
    text(row, key).to_string()
}

impl Drop for Pc {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

fn cable() -> Link {
    Link { id: CABLE, alias: "Ethernet", name: "Office", wired: true, online: true, category: 0 }
}

fn wifi() -> Link {
    Link { id: WIFI, alias: "Wi-Fi", name: "Guests", wired: false, online: true, category: 0 }
}

fn later() -> Link {
    Link { id: LATER, alias: "Ethernet", name: "Lab", wired: true, online: true, category: 0 }
}

fn cable_rule() -> String {
    format!("TCP 8000 for {PROGRAM} on Ethernet (Private)")
}

#[test]
fn a_yes_marks_the_cable_network_private_with_a_rule_and_leaves_the_wifi() {
    let pc = Pc::new("yes", vec![wifi(), cable()]);
    let (code, person) = pc.setup(Form::Ask, Some("yes\n"));
    // 4: the Advisor's memory is not for this PC; the network is done.
    assert_eq!((code, person.asked), (4, 1), "{}", person.said);
    assert_eq!((pc.category(CABLE), pc.category(WIFI)), ("Private", "Public"));
    let windows = pc.windows.borrow();
    let name = format!("Ragon-Node-ragon-node-TCP-Setup-{}-{}", CABLE.0, CABLE.1);
    assert_eq!(windows.rules, [(name, cable_rule())]);
    let rows = [
        [format!("network {}", CABLE.1), "Public".into(), "Private".into()],
        [format!("rule {} {}", CABLE.0, CABLE.1), "none".into(), cable_rule()],
        ["later-networks".into(), "off".into(), "on".into()],
    ];
    assert_eq!(pc.record(), rows);
    // All the old values were in the record before Windows was asked to change the first.
    for [id, before, _] in &rows {
        assert!(windows.record_then.contains(id) && windows.record_then.contains(before), "{}", windows.record_then);
    }
    assert!(person.said.contains("  change   network Office on Ethernet (cable): Public now, Private after"), "{}", person.said);
    assert!(!person.said.contains("Guests"), "{}", person.said);
}

#[test]
fn without_a_yes_the_networks_stay_as_they_are() {
    let pc = Pc::new("no", vec![cable()]);
    for (form, answer) in [(Form::Ask, Some("no\n")), (Form::Ask, None), (Form::Plan(None), Some("yes\n"))] {
        let (code, person) = pc.setup(form, answer);
        assert_eq!(code, 3, "{}", person.said);
        assert!(person.said.contains("the same for every cable network this PC is connected to later"), "{}", person.said);
    }
    assert!(pc.windows.borrow().writes.is_empty());
    assert_eq!((pc.category(CABLE), pc.record()), ("Public", Vec::new()));
}

#[test]
fn wifi_is_set_where_there_is_no_cable_and_a_domain_network_keeps_its_place() {
    let pc = Pc::new("wifi", vec![wifi()]);
    assert_eq!(pc.setup(Form::Yes, None).0, 4);
    assert_eq!(pc.category(WIFI), "Private");
    let pc = Pc::new("domain", vec![Link { category: 2, ..cable() }]);
    assert_eq!(pc.setup(Form::Yes, None).0, 4);
    assert_eq!(pc.category(CABLE), "Domain");
    assert_eq!(pc.windows.borrow().writes, ["AddRule", "TaskOn"]);
    assert!(pc.windows.borrow().rules[0].1.ends_with("(Domain)"));
}

#[test]
fn a_second_run_has_nothing_to_ask() {
    let pc = Pc::new("again", vec![cable()]);
    pc.setup(Form::Yes, None);
    let (record, writes) = (pc.record(), pc.windows.borrow().writes.len());
    let (_, person) = pc.setup(Form::Ask, Some("yes\n"));
    assert_eq!((person.asked, pc.record(), pc.windows.borrow().writes.len()), (0, record, writes), "{}", person.said);
}

#[test]
fn a_cable_network_that_appears_later_is_set_with_no_question_and_can_go_back() {
    let pc = Pc::new("later", vec![cable()]);
    pc.setup(Form::Yes, None);
    pc.windows.borrow_mut().links[0].online = false;
    pc.windows.borrow_mut().links.push(later());
    let (code, said) = pc.connected();
    assert_eq!(code, 0, "{said}");
    assert_eq!(pc.category(LATER), "Private");
    assert_eq!(pc.windows.borrow().rules.len(), 2);
    let record = pc.record();
    assert_eq!(record.len(), 5);
    assert!(record.contains(&[format!("network {}", LATER.1), "Public".into(), "Private".into()]), "{record:?}");
}

#[test]
fn a_network_that_appears_later_stays_without_that_yes() {
    let pc = Pc::new("later-no", vec![later()]);
    assert_eq!(pc.connected().0, 0);
    assert_eq!((pc.category(LATER), pc.record()), ("Public", Vec::new()));
    // A Wi-Fi network never comes under it: a phone's or a hotel's is not the node's.
    let pc = Pc::new("later-wifi", vec![cable()]);
    pc.setup(Form::Yes, None);
    pc.windows.borrow_mut().links.push(wifi());
    assert_eq!(pc.connected().0, 0);
    assert_eq!(pc.category(WIFI), "Public");
}

#[test]
fn a_network_that_the_person_set_back_is_left_at_its_next_connection() {
    let pc = Pc::new("set-back", vec![cable()]);
    pc.setup(Form::Yes, None);
    pc.windows.borrow_mut().links[0].category = 0;
    let writes = pc.windows.borrow().writes.len();
    assert_eq!(pc.connected().0, 0);
    assert_eq!((pc.category(CABLE), pc.windows.borrow().writes.len()), ("Public", writes));
}

/// The network is Private and its rule is missing: the next connection makes it, and what the person
/// changes after that stays.
#[test]
fn a_rule_that_failed_at_the_first_connection_is_made_at_the_next() {
    let pc = Pc::new("rule-later", vec![cable()]);
    pc.setup(Form::Yes, None);
    pc.windows.borrow_mut().links.push(later());
    pc.windows.borrow_mut().rule_fails = true;
    let (code, said) = pc.connected();
    assert_eq!((code, pc.category(LATER), pc.windows.borrow().rules.len()), (1, "Private", 1), "{said}");
    pc.windows.borrow_mut().rule_fails = false;
    let (code, said) = pc.connected();
    assert_eq!((code, pc.category(LATER)), (0, "Private"), "{said}");
    let name = format!("Ragon-Node-ragon-node-TCP-Setup-{}-{}", LATER.0, LATER.1);
    assert_eq!(pc.windows.borrow().rules.get(1), Some(&(name, cable_rule())), "{said}");
    let record = pc.record();
    assert!(record.contains(&[format!("network {}", LATER.1), "Public".into(), "Private".into()]), "{record:?}");
    assert!(record.contains(&[format!("rule {} {}", LATER.0, LATER.1), "none".into(), cable_rule()]), "{record:?}");

    let writes = pc.windows.borrow().writes.len();
    pc.windows.borrow_mut().links[1].category = 0;
    pc.windows.borrow_mut().rules.pop();
    assert_eq!(pc.connected().0, 0);
    assert_eq!((pc.category(LATER), pc.windows.borrow().writes.len(), pc.record()), ("Public", writes, record));
}

#[test]
fn a_rule_that_failed_after_the_question_is_made_at_the_next_connection() {
    let pc = Pc::new("rule-asked", vec![cable()]);
    pc.windows.borrow_mut().rule_fails = true;
    let (code, person) = pc.setup(Form::Ask, Some("yes\n"));
    assert_eq!((code, pc.category(CABLE)), (1, "Private"), "{}", person.said);
    pc.windows.borrow_mut().rule_fails = false;
    let (code, said) = pc.connected();
    assert_eq!((code, pc.windows.borrow().rules.len()), (0, 1), "{said}");
    assert!(pc.record().contains(&[format!("network {}", CABLE.1), "Public".into(), "Private".into()]));
    assert!(pc.uninstalled().0);
    assert_eq!((pc.category(CABLE), pc.windows.borrow().rules.len()), ("Public", 0));
}

/// Its rule is still missing, but the network itself was set and the person has set it back.
#[test]
fn a_network_set_back_before_its_rule_was_made_is_left() {
    let pc = Pc::new("rule-set-back", vec![cable()]);
    pc.windows.borrow_mut().rule_fails = true;
    pc.setup(Form::Yes, None);
    pc.windows.borrow_mut().rule_fails = false;
    pc.windows.borrow_mut().links[0].category = 0;
    let writes = pc.windows.borrow().writes.len();
    assert_eq!(pc.connected().0, 0);
    assert_eq!((pc.category(CABLE), pc.windows.borrow().writes.len()), ("Public", writes));
}

/// The record as a power cut leaves it: every change is written down and none is marked as done.
#[test]
fn a_set_up_that_was_cut_is_finished_at_the_next_connection_and_then_is_the_persons() {
    let pc = Pc::new("cut", vec![Link { category: 1, ..cable() }]);
    write_record(&pc, r#", "pending": true"#);
    assert_eq!(pc.connected().0, 0);
    assert_eq!(pc.windows.borrow().writes, ["AddRule"]);
    pc.windows.borrow_mut().links[0].category = 0;
    assert_eq!(pc.connected().0, 0);
    assert_eq!((pc.category(CABLE), pc.windows.borrow().writes.len()), ("Public", 1));
}

/// A record without the mark, as the first version wrote it: its settings count as done, and all go back.
#[test]
fn a_record_without_the_mark_is_read_whole_and_its_networks_are_left() {
    let pc = Pc::new("no-mark", vec![Link { category: 1, ..cable() }]);
    write_record(&pc, "");
    let record = pc.record();
    assert_eq!((pc.connected().0, pc.windows.borrow().writes.len(), pc.record()), (0, 0, record));
    pc.windows.borrow_mut().rules.push((format!("Ragon-Node-ragon-node-TCP-Setup-{}-{}", CABLE.0, CABLE.1), cable_rule()));
    pc.windows.borrow_mut().task = Some(Value::Null);
    let (all, said) = pc.uninstalled();
    assert!(all, "{said}");
    assert_eq!((pc.category(CABLE), pc.windows.borrow().rules.len(), pc.record()), ("Public", 0, Vec::new()));
}

fn write_record(pc: &Pc, mark: &str) {
    let row = |id: String, before: &str, after: String| {
        format!(r#"{{"id": "{id}", "name": "a setting", "before": "{before}", "after": {}{mark}}}"#, Value::str(after).to_json())
    };
    let rows = [
        row(format!("network {}", CABLE.1), "Public", "Private".into()),
        row(format!("rule {} {}", CABLE.0, CABLE.1), "none", cable_rule()),
        row("later-networks".into(), "off", "on".into()),
    ];
    std::fs::create_dir_all(&pc.folder).unwrap();
    std::fs::write(pc.folder.join("host.json"), format!(r#"{{"changes": [{}]}}"#, rows.join(", "))).unwrap();
}

#[test]
fn a_damaged_record_changes_nothing() {
    let pc = Pc::new("damaged", vec![cable()]);
    std::fs::create_dir_all(&pc.folder).unwrap();
    std::fs::write(pc.folder.join("host.json"), "{\"changes\": [{\"id\": \"later-networks\"").unwrap();
    assert_eq!(pc.connected().0, 1);
    let (code, person) = pc.setup(Form::Yes, None);
    assert_eq!(code, 1, "{}", person.said);
    assert!(person.said.contains("the old values could not be written down"), "{}", person.said);
    assert!(pc.windows.borrow().writes.is_empty());
}

#[test]
fn the_task_runs_the_installed_ragon_as_the_system_when_a_network_connects() {
    let pc = Pc::new("task", vec![cable()]);
    pc.setup(Form::Yes, None);
    let windows = pc.windows.borrow();
    let task = windows.task.as_ref().unwrap();
    let xml = text(task, "xml");
    assert!(xml.contains(&format!("<Command>{RAGON}</Command><Arguments>server setup --network-connected</Arguments>")), "{xml}");
    assert!(xml.contains("<UserId>S-1-5-18</UserId>") && xml.contains("EventID=10000"), "{xml}");
    assert!(xml.contains("Microsoft-Windows-NetworkProfile/Operational"), "{xml}");
    // The query is text inside the task: its own marks do not end it.
    assert!(xml.contains("<Subscription>&lt;QueryList&gt;"), "{xml}");
}

#[test]
fn the_rule_is_for_the_engine_and_port_of_the_installed_service() {
    let line = |rest: &str| format!(r#""{RAGON}" server run --service --name ragon-node --state-dir C:\ProgramData\Ragon\node --port 8123 {rest}-- "{PROGRAM}" --model x"#);
    let rule = served("ragon-node", "", &line("--advertise node-1234 ")).unwrap();
    assert_eq!((rule.program(), rule.port()), (PROGRAM, 8123));
    assert!(served("ragon-node", "", &line("")).unwrap_err().contains("not offered to other computers"));
    assert!(served("ragon-node", "", r"C:\other\service.exe -run").is_err());
}

/// Tracker #4443: the uninstall puts back the networks of the set-up and of later, connected or not.
#[test]
fn the_uninstall_puts_the_networks_the_rules_and_the_task_back() {
    let pc = Pc::new("back", vec![cable(), wifi()]);
    pc.setup(Form::Yes, None);
    pc.windows.borrow_mut().links[0].online = false;
    pc.windows.borrow_mut().links.push(later());
    pc.connected();
    let (all, said) = pc.uninstalled();
    assert!(all, "{said}");
    assert_eq!((pc.category(CABLE), pc.category(LATER), pc.category(WIFI)), ("Public", "Public", "Public"));
    let windows = pc.windows.borrow();
    assert!(windows.rules.is_empty() && windows.task.is_none());
    assert!(!pc.folder.join("host.json").exists());
    // First the task: it would set the networks again.
    let back = windows.writes.iter().position(|write| write == "TaskOff").unwrap();
    assert!(windows.writes.iter().position(|write| write == "Public").unwrap() > back, "{:?}", windows.writes);
}

#[test]
fn what_the_person_changed_since_stays_and_what_was_right_before_is_not_ragons() {
    let pc = Pc::new("back-changed", vec![cable(), later()]);
    pc.windows.borrow_mut().links[1].category = 1;
    pc.setup(Form::Yes, None);
    // A domain takes the first network over; its rule is opened to everybody.
    pc.windows.borrow_mut().links[0].category = 2;
    let name = pc.windows.borrow().rules[0].0.clone();
    pc.windows.borrow_mut().rules[0].1 = "changed: TCP 8000 for everybody".into();
    let (all, said) = pc.uninstalled();
    assert!(all, "{said}");
    assert_eq!((pc.category(CABLE), pc.category(LATER)), ("Domain", "Private"));
    assert_eq!(pc.windows.borrow().rules.iter().map(|(name, _)| name).collect::<Vec<_>>(), [&name]);
    assert!(said.contains("Domain; it was changed since, and was Public before Ragon"), "{said}");
}

#[test]
fn as_long_as_the_task_stays_nothing_else_goes_back() {
    let pc = Pc::new("back-task", vec![cable()]);
    pc.setup(Form::Yes, None);
    let record = pc.record();
    pc.windows.borrow_mut().task_stays = true;
    let (all, said) = pc.uninstalled();
    assert!(!all && said.contains("Access is denied."), "{said}");
    assert_eq!((pc.category(CABLE), pc.record()), ("Private", record));
    pc.windows.borrow_mut().task_stays = false;
    assert!(pc.uninstalled().0);
    assert_eq!((pc.category(CABLE), pc.record()), ("Public", Vec::new()));
}

#[test]
fn the_way_back_by_hand_asks_once_and_a_network_that_is_gone_is_settled() {
    let pc = Pc::new("back-hand", vec![cable()]);
    pc.setup(Form::Yes, None);
    let (code, person) = pc.restore(Form::Plan(None), None);
    assert_eq!((code, person.asked, pc.category(CABLE)), (3, 0, "Private"), "{}", person.said);
    let (code, person) = pc.restore(Form::Ask, Some("no\n"));
    assert_eq!((code, person.asked, pc.category(CABLE)), (3, 1, "Private"), "{}", person.said);
    pc.windows.borrow_mut().links.clear();
    let (code, person) = pc.restore(Form::Ask, Some("yes\n"));
    assert_eq!((code, person.asked), (0, 1), "{}", person.said);
    assert!(person.said.contains("  gone     network Office"), "{}", person.said);
    assert_eq!(pc.record(), Vec::<[String; 3]>::new());
    assert_eq!(pc.restore(Form::Ask, Some("yes\n")).0, 0);
}

#[test]
#[ignore = "bug #6281: a memory refusal after a network change reports that nothing changed"]
fn a_refused_memory_step_after_network_changes_is_not_nothing_changed() {
    let pc = Pc::new("memory-record", vec![cable()]);
    let mut person = Person { answer: Some("yes"), asked: 0, said: String::new() };
    let (code, memory_said) = pc.with(|node| {
        node.memory.readings = Readings {
            administrator: Some(true),
            graphics_chip: Some(true),
            dedicated: Some(1872),
            physical: Some(128_682),
            commit_used: Some(10_079),
            page_file_active: Some(30_720),
            page_files: Some(vec![r"?:\pagefile.sys".into()]),
            graphics: Some((2048, vec![2048, 98_304])),
            system_drive: Some("C:".into()),
            free: Some(1_500_000),
            encryption_on: Some(false),
            restart_pending: Some(false),
        };
        let code = run(&Form::Ask, node, &mut person);
        (code, node.memory.said.clone())
    });
    let said = person.said + &memory_said;
    assert_eq!(person.asked, 1, "{said}");
    assert_eq!(pc.category(CABLE), "Private", "{said}");
    assert!(said.contains("the memory record is unwritable"), "{said}");
    assert_eq!(code, 1, "{said}");
    assert!(!said.contains("Nothing was changed"), "{said}");
}
