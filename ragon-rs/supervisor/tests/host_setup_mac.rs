//! `ragon server setup` on a Mac (tracker #4442): the yes, the order of record and change, and what is
//! read back. `pmset` and the terminal are stood in for; the record is a file in a real folder.
#![cfg(unix)]

use std::cell::RefCell;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::rc::Rc;

use ragon_supervisor::held_folder::Folder;
use ragon_supervisor::host_setup::{Console, Form, restore, run};
use ragon_supervisor::host_setup_mac::MacNode;

/// The power settings of a Mac on mains, and what was run against them.
struct Pmset {
    values: Vec<(String, String)>,
    ran: Vec<String>,
    /// What the record held when `pmset` was first asked to change something.
    record_then: Option<String>,
    refuses: &'static str,
}

struct Mac {
    pmset: Rc<RefCell<Pmset>>,
    state: PathBuf,
}

struct Person {
    answer: Option<&'static str>,
    asked: usize,
    said: String,
    /// Runs while the question stands.
    meanwhile: Box<dyn FnMut()>,
}

impl Console for Person {
    fn ask(&mut self, _: &str) -> Option<String> {
        self.asked += 1;
        (self.meanwhile)();
        self.answer.map(String::from)
    }
    fn say(&mut self, line: &str) {
        self.said.push_str(line);
        self.said.push('\n');
    }
}

fn person(answer: Option<&'static str>) -> Person {
    Person { answer, asked: 0, said: String::new(), meanwhile: Box::new(|| {}) }
}

impl Mac {
    fn new(name: &str, values: &[(&str, &str)]) -> Mac {
        let state = std::env::temp_dir().join(format!("ragon-host-setup-mac-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&state);
        std::fs::create_dir_all(&state).unwrap();
        let values = values.iter().map(|(key, value)| (key.to_string(), value.to_string())).collect();
        let pmset = Pmset { values, ran: Vec::new(), record_then: None, refuses: "" };
        Mac { pmset: Rc::new(RefCell::new(pmset)), state: state.canonicalize().unwrap() }
    }

    fn setup(&self, form: Form, person: &mut Person) -> i32 {
        self.setup_as(form, person, None)
    }

    fn setup_as(&self, form: Form, person: &mut Person, no_rights: Option<&str>) -> i32 {
        self.act(false, form, person, no_rights)
    }

    /// `server setup --restore`.
    fn restore(&self, form: Form, person: &mut Person) -> i32 {
        self.act(true, form, person, None)
    }

    fn act(&self, back: bool, form: Form, person: &mut Person, no_rights: Option<&str>) -> i32 {
        let (pmset, record) = (self.pmset.clone(), self.record_file());
        let answers = move |program: &str, args: &[String]| {
            let mut pmset = pmset.borrow_mut();
            let words: Vec<&str> = args.iter().map(String::as_str).collect();
            match (program, &words[..]) {
                ("pmset", ["-g", "custom"]) => {
                    Ok(pmset.values.iter().fold("AC Power:\n".to_string(), |text, (key, value)| format!("{text} {key} {value}\n")))
                }
                ("pmset", ["-g", "batt"]) => Ok("Now drawing from 'AC Power'\n".into()),
                ("sysctl", ["-n", "iogpu.wired_limit_mb"]) => Ok("0\n".into()),
                ("pmset", ["-c", key, value]) => {
                    if pmset.ran.is_empty() {
                        pmset.record_then = std::fs::read_to_string(&record).ok();
                    }
                    pmset.ran.push(format!("{key} {value}"));
                    if pmset.refuses == *key {
                        return Err("pmset: not permitted".into());
                    }
                    pmset.values.iter_mut().find(|(name, _)| name == key).unwrap().1 = value.to_string();
                    Ok(String::new())
                }
                other => panic!("nothing else is run: {other:?}"),
            }
        };
        let mut node = MacNode {
            run: answers,
            folder: Ok(Folder::open(&self.state).unwrap()),
            writer: std::fs::metadata(&self.state).unwrap().uid(),
            no_rights: no_rights.map(String::from),
            command: "`sudo ragon server setup`".into(),
        };
        if back { restore(&form, &mut node, person) } else { run(&form, &mut node, person) }
    }

    fn record_file(&self) -> PathBuf {
        self.state.join("pmset-before.txt")
    }

    fn record(&self) -> Option<String> {
        std::fs::read_to_string(self.record_file()).ok()
    }

    fn set(&self, key: &str, value: &str) {
        self.pmset.borrow_mut().values.iter_mut().find(|(name, _)| name == key).unwrap().1 = value.into();
    }

    fn values(&self) -> String {
        self.pmset.borrow().values.iter().map(|(key, value)| format!("{key} {value}")).collect::<Vec<_>>().join(", ")
    }
}

impl Drop for Mac {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.state);
    }
}

const FRESH: [(&str, &str); 3] = [("sleep", "10"), ("autorestart", "0"), ("womp", "1")];

#[test]
fn a_yes_sets_what_differs_after_the_old_values_are_in_the_record() {
    let mac = Mac::new("yes", &FRESH);
    let mut person = person(Some("yes\n"));
    assert_eq!(mac.setup(Form::Ask, &mut person), 0, "{}", person.said);
    assert_eq!(person.asked, 1);
    assert_eq!(mac.values(), "sleep 0, autorestart 1, womp 1");
    // What was right already is not touched, and not taken for a change of Ragon's.
    assert_eq!(mac.pmset.borrow().ran, ["sleep 0", "autorestart 1"]);
    assert_eq!(mac.pmset.borrow().record_then.as_deref(), Some("sleep 10\nautorestart 0\n"));
    assert_eq!(mac.record().as_deref(), Some("sleep 10\nautorestart 0\n"));
}

#[test]
fn anything_but_a_yes_changes_nothing_and_writes_nothing() {
    for answer in [None, Some(""), Some("no\n"), Some("y\n")] {
        let mac = Mac::new("no", &FRESH);
        let mut person = person(answer);
        assert_eq!(mac.setup(Form::Ask, &mut person), 3, "{}", person.said);
        assert_eq!((mac.pmset.borrow().ran.len(), mac.record()), (0, None));
        assert!(person.said.contains("To set it later, run `sudo ragon server setup`."), "{}", person.said);
    }
}

#[test]
fn a_run_nobody_watches_asks_nothing_and_changes_only_with_its_yes() {
    let mac = Mac::new("unattended", &FRESH);
    let mut nobody = person(None);
    assert_eq!(mac.setup(Form::Plan(None), &mut nobody), 3);
    assert_eq!((mac.pmset.borrow().ran.len(), mac.record()), (0, None));
    assert_eq!(mac.setup(Form::Yes, &mut nobody), 0, "{}", nobody.said);
    assert_eq!(nobody.asked, 0);
    assert_eq!(mac.values(), "sleep 0, autorestart 1, womp 1");
}

#[test]
fn without_administrator_rights_it_is_not_asked() {
    let mac = Mac::new("rights", &FRESH);
    let mut person = person(Some("yes\n"));
    assert_eq!(mac.setup_as(Form::Ask, &mut person, Some("this needs administrator rights")), 4);
    assert_eq!((person.asked, mac.pmset.borrow().ran.len(), mac.record()), (0, 0, None));
    assert!(person.said.contains("this needs administrator rights"));
}

#[test]
fn a_record_that_cannot_be_written_stops_the_change() {
    let mac = Mac::new("record", &FRESH);
    // Something of that name that root did not write and that cannot be replaced: a folder that is not empty.
    std::fs::create_dir_all(mac.state.join("pmset-before.txt")).unwrap();
    let mut permissions = std::fs::metadata(&mac.state).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o555);
    std::fs::set_permissions(&mac.state, permissions.clone()).unwrap();
    let mut person = person(Some("yes\n"));
    let code = mac.setup(Form::Ask, &mut person);
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(&mac.state, permissions).unwrap();
    assert_eq!(code, 1, "{}", person.said);
    assert_eq!(mac.pmset.borrow().ran.len(), 0);
    assert!(person.said.contains("the old values could not be written down"), "{}", person.said);
}

#[test]
fn a_value_changed_while_the_question_stood_stops_the_change() {
    let mac = Mac::new("meanwhile", &FRESH);
    let mut person = person(Some("yes\n"));
    let pmset = mac.pmset.clone();
    person.meanwhile = Box::new(move || pmset.borrow_mut().values[0].1 = "45".into());
    assert_eq!(mac.setup(Form::Ask, &mut person), 1, "{}", person.said);
    assert_eq!((mac.pmset.borrow().ran.len(), mac.record()), (0, None));
}

#[test]
fn a_setting_the_mac_refuses_is_named_and_the_run_fails() {
    let mac = Mac::new("refused", &FRESH);
    mac.pmset.borrow_mut().refuses = "autorestart";
    let mut person = person(Some("yes\n"));
    assert_eq!(mac.setup(Form::Ask, &mut person), 1, "{}", person.said);
    assert!(person.said.contains("  not done start again after a power cut (pmset autorestart): pmset: not permitted"), "{}", person.said);
    assert!(person.said.contains("  done     sleep on mains power"), "{}", person.said);
}

/// What a record names is not taken for set: each run reads the Mac.
#[test]
fn a_setting_the_mac_refused_is_set_by_the_next_run() {
    let mac = Mac::new("refused-once", &FRESH);
    mac.pmset.borrow_mut().refuses = "autorestart";
    assert_eq!(mac.setup(Form::Yes, &mut person(None)), 1);
    mac.pmset.borrow_mut().refuses = "";
    assert_eq!(mac.setup(Form::Yes, &mut person(None)), 0);
    assert_eq!(mac.values(), "sleep 0, autorestart 1, womp 1");
    assert_eq!(mac.record().as_deref(), Some("sleep 10\nautorestart 0\n"));
}

/// The values from before the first change stay in the record, and a value that the person set since is
/// the one to go back to.
#[test]
fn a_second_run_keeps_the_first_old_values() {
    let mac = Mac::new("again", &FRESH);
    assert_eq!(mac.setup(Form::Yes, &mut person(None)), 0);
    assert_eq!(mac.setup(Form::Yes, &mut person(None)), 0);
    assert_eq!(mac.record().as_deref(), Some("sleep 10\nautorestart 0\n"));
    mac.set("sleep", "45");
    assert_eq!(mac.setup(Form::Yes, &mut person(None)), 0);
    assert_eq!(mac.record().as_deref(), Some("sleep 45\nautorestart 0\n"));
    assert_eq!(mac.values(), "sleep 0, autorestart 1, womp 1");
}

/// Tracker #4443: only what the set-up changed goes back, and a value changed since stays.
#[test]
fn the_way_back_restores_the_old_values_and_leaves_what_was_changed_since() {
    let mac = Mac::new("back", &FRESH);
    assert_eq!(mac.setup(Form::Yes, &mut person(None)), 0);
    mac.set("autorestart", "7");
    let mut plan = person(None);
    assert_eq!(mac.restore(Form::Plan(None), &mut plan), 3, "{}", plan.said);
    assert_eq!(mac.values(), "sleep 0, autorestart 7, womp 1");
    let mut person = person(Some("yes\n"));
    assert_eq!(mac.restore(Form::Ask, &mut person), 0, "{}", person.said);
    assert_eq!(person.asked, 1);
    assert_eq!(mac.values(), "sleep 10, autorestart 7, womp 1");
    assert_eq!(mac.record(), None);
    assert!(person.said.contains("(pmset autorestart): 7; it was changed since, and was 0 before Ragon"), "{}", person.said);
}

#[test]
fn the_way_back_needs_its_own_yes_and_keeps_what_it_could_not_restore() {
    let mac = Mac::new("back-no", &FRESH);
    assert_eq!(mac.restore(Form::Ask, &mut person(Some("yes\n"))), 0);
    assert_eq!(mac.pmset.borrow().ran.len(), 0);
    assert_eq!(mac.setup(Form::Yes, &mut person(None)), 0);
    assert_eq!(mac.restore(Form::Ask, &mut person(Some("no\n"))), 3);
    assert_eq!(mac.values(), "sleep 0, autorestart 1, womp 1");
    mac.pmset.borrow_mut().refuses = "sleep";
    let mut person = person(None);
    assert_eq!(mac.restore(Form::Yes, &mut person), 1, "{}", person.said);
    assert_eq!(mac.values(), "sleep 0, autorestart 0, womp 1");
    assert_eq!(mac.record().as_deref(), Some("sleep 10\n"));
    assert!(person.said.contains("pmset: not permitted. It was 10 before Ragon"), "{}", person.said);
}

#[test]
#[ignore = "bug #6293: an unreadable Mac restore record hides the sudo instruction"]
fn restore_without_rights_says_sudo() {
    let mut node = MacNode {
        run: |_: &str, _: &[String]| panic!("no command is needed to diagnose the unreadable record"),
        folder: Err("the node's folder cannot be opened: Permission denied".into()),
        writer: 0,
        no_rights: Some("this needs administrator rights: `sudo ragon server setup`".into()),
        command: "`sudo ragon server setup`".into(),
    };
    let mut unprivileged = person(None);
    assert_eq!(restore(&Form::Plan(None), &mut node, &mut unprivileged), 4, "{}", unprivileged.said);
    assert!(unprivileged.said.contains("sudo ragon server setup") && unprivileged.said.contains("--restore"), "{}", unprivileged.said);
    assert_eq!(unprivileged.asked, 0);

    node.no_rights = None;
    let mut elevated = person(None);
    assert_eq!(restore(&Form::Plan(None), &mut node, &mut elevated), 1, "{}", elevated.said);
    assert!(elevated.said.contains("Permission denied"), "{}", elevated.said);
}
