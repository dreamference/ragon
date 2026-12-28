//! What a Windows node needs of its PC, for `ragon server setup` (`host_setup.rs`): its network marked
//! Private with a firewall rule for the model server there ([`crate::network_setup_windows`]), the same
//! for a cable network that appears later, and the graphics memory and the page file for the Advisor
//! ([`crate::memory_setup`]).
//!
//! A connected cable is the node's network and Wi-Fi is then left alone. For a later network there is a
//! line of its own in the question: after that yes a scheduled task runs `server setup
//! --network-connected` as the system when Windows reports a connection. It acts only while the record
//! holds that yes, only on a cable network that the record does not name yet or whose change is still
//! pending there, and writes the old values down first. A network that the person set back is in the
//! record as done, and so stays as they left it.
//!
//! It compiles everywhere: [`this_pc`] alone needs Windows, and a test and a readings file put their own
//! computer in its place.

use std::any::Any;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::host_setup::{Console, Node, Row, Setting, State, change, changes, read_record, record_text};
use crate::json::Value;
use crate::memory_setup::{Computer, DONE, FAILED, FromFile, Readings};
use crate::network_setup_windows::{Adapter, Category, Connection, ConnectionId, Preview, Reconcile, Rule, ask, rule_name};

/// The scheduled task's words after `server setup`.
pub const CONNECTED: &str = "--network-connected";
const TASK: &str = "Ragon network setup";
const TASK_WORDS: &str = "server setup --network-connected";
const RECORD: &str = "host.json";
/// The setting for the networks of later, and its value after a yes.
const LATER: &str = "later-networks";
const ON: &str = "on";
const NO_RULE: &str = "none";
const SCRIPT: &str = include_str!("host_setup_windows.ps1");

pub struct WindowsNode<M, R> {
    pub memory: M,
    pub administrator: bool,
    /// Runs a script in Windows' own PowerShell.
    pub run: R,
    /// The model server that others on the network reach; or why there is none.
    pub service: Result<Rule, String>,
    /// The installed ragon.exe, which the scheduled task starts: no user can change it.
    pub program: String,
    /// Where the record is.
    pub folder: PathBuf,
}

fn category(category: Category) -> &'static str {
    match category {
        Category::Public => "Public",
        Category::Private => "Private",
        Category::Domain => "Domain",
    }
}

/// The rule in the words of `Get-SetupRule`.
fn rule_words(rule: &Rule, connection: &Connection) -> String {
    format!("TCP {} for {} on {} ({})", rule.port(), rule.program(), connection.alias, connection.category.firewall_profile())
}

fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The task: at Windows' own report of a connection (NetworkProfile 10000), a few seconds later, when
/// the network has its category; one after the other.
fn task_xml(program: &str) -> String {
    const LOG: &str = "Microsoft-Windows-NetworkProfile/Operational";
    let query = format!(r#"<QueryList><Query Id="0" Path="{LOG}"><Select Path="{LOG}">*[System[(EventID=10000)]]</Select></Query></QueryList>"#);
    format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<RegistrationInfo><Source>Ragon</Source><Description>Sets up a cable network that appears later for the Ragon node, as agreed in ragon server setup.</Description></RegistrationInfo>
<Triggers><EventTrigger><Enabled>true</Enabled><Subscription>{}</Subscription><Delay>PT5S</Delay></EventTrigger></Triggers>
<Principals><Principal id="System"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
<Settings><MultipleInstancesPolicy>Queue</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><ExecutionTimeLimit>PT5M</ExecutionTimeLimit></Settings>
<Actions Context="System"><Exec><Command>{}</Command><Arguments>{TASK_WORDS}</Arguments></Exec></Actions>
</Task>"#,
        xml_text(&query),
        xml_text(program)
    )
}

/// What an id in the record names.
enum Named {
    Network(String),
    Rule(ConnectionId),
    Later,
}

fn named(id: &str) -> Result<Named, String> {
    match id.split(' ').collect::<Vec<_>>()[..] {
        // The network stands for the adapter too: only the form of both is asked.
        ["network", network] => Ok(Named::Network(ConnectionId::new(network, network)?.network().into())),
        ["rule", adapter, network] => Ok(Named::Rule(ConnectionId::new(adapter, network)?)),
        [LATER] => Ok(Named::Later),
        _ => Err(format!("{id} is not a setting of a Windows node")),
    }
}

impl<M, R: FnMut(&str) -> Result<String, String>> WindowsNode<M, R> {
    fn ask(&mut self, operation: &str, fields: Vec<(String, Value)>) -> Result<Option<String>, String> {
        match ask(&mut self.run, SCRIPT, operation, fields)? {
            Value::Null => Ok(None),
            Value::String(said) => Ok(Some(said)),
            _ => Err("Windows gave no answer that is known".into()),
        }
    }

    fn task(&self) -> Vec<(String, Value)> {
        vec![
            ("task".into(), Value::str(TASK)),
            ("program".into(), Value::str(&self.program)),
            ("arguments".into(), Value::str(TASK_WORDS)),
        ]
    }

    /// The network and the rule of each connection in `chosen`.
    fn networks(&mut self, rule: &Rule, chosen: &[Connection]) -> Vec<Setting> {
        let mut all = Vec::new();
        for connection in chosen {
            let how = if connection.wired { "cable" } else { "Wi-Fi" };
            let name = format!("network {} on {} ({how})", connection.name, connection.alias);
            let id = format!("network {}", connection.id.network());
            let preview = match Adapter(&mut self.run).preview(&connection.id, rule) {
                Ok(Some(preview)) => preview,
                // It went away meanwhile.
                Ok(None) => continue,
                Err(why) => {
                    all.push(Setting { id, name, now: String::new(), state: State::Missing(why) });
                    continue;
                }
            };
            let Preview { connection, rule_already_present, .. } = preview;
            let state = if connection.category == Category::Public { State::Change("Private".into()) } else { State::Right };
            all.push(Setting { id, name, now: category(connection.category).into(), state });
            let words = rule_words(rule, &connection);
            all.push(Setting {
                id: format!("rule {} {}", connection.id.adapter(), connection.id.network()),
                name: format!("firewall rule for the model server on {}, for this local network only", connection.name),
                now: if rule_already_present { words.clone() } else { NO_RULE.into() },
                state: if rule_already_present { State::Right } else { State::Change(words) },
            });
        }
        all
    }

    fn later(&mut self) -> Setting {
        let setting = |now: &str, state| Setting {
            id: LATER.into(),
            name: format!("the same for every cable network this PC is connected to later (scheduled task {TASK})"),
            now: now.into(),
            state,
        };
        let fields = self.task();
        match self.ask("Task", fields) {
            Ok(Some(now)) if now == ON => setting(ON, State::Right),
            Ok(Some(now)) if now == "off" => setting("off", State::Change(ON.into())),
            Ok(_) => setting("", State::Missing("a scheduled task of that name is there and is not as Ragon makes it: remove it first".into())),
            Err(why) => setting("", State::Missing(format!("could not be read: {why}"))),
        }
    }

    fn open_network(&mut self, wanted: impl Fn(&ConnectionId) -> bool) -> Result<(), String> {
        let rule = self.service.clone()?;
        let mut adapter = Adapter(&mut self.run);
        let found = adapter.connections()?.into_iter().find(|connection| wanted(&connection.id)).ok_or("it is not connected any more")?;
        let preview = adapter.preview(&found.id, &rule)?.ok_or("it is not connected any more")?;
        match adapter.prepare(&preview.approve()?)? {
            Reconcile::Change(prepared) => adapter.apply(&prepared),
            Reconcile::Unchanged => Ok(()),
            Reconcile::NeedsApproval => Err("it has changed since the question. Run this again".into()),
        }
    }

    /// The rule is found by its name also when the service is gone.
    fn rule_name(&self, connection: &ConnectionId) -> Vec<(String, Value)> {
        let service = self.service.as_ref().map_or(crate::cli::DEFAULT_SERVICE_NAME, |rule| rule.service());
        vec![("ruleName".into(), Value::str(rule_name(service, connection)))]
    }

    fn record_file(&self) -> PathBuf {
        self.folder.join(RECORD)
    }
}

impl<M: Computer, R: FnMut(&str) -> Result<String, String>> Node for WindowsNode<M, R> {
    fn look(&mut self) -> Vec<Setting> {
        let network = |now: String, state| Setting { id: "network".into(), name: "network".into(), now, state };
        let rule = match self.service.clone() {
            Ok(rule) => rule,
            Err(why) => return vec![network(format!("left as it is: {why}"), State::Note)],
        };
        let mut all = match Adapter(&mut self.run).connections() {
            Err(why) => vec![network(String::new(), State::Missing(format!("could not be read: {why}")))],
            Ok(connections) => {
                let wired = connections.iter().any(|connection| connection.wired);
                let chosen: Vec<_> = connections.into_iter().filter(|connection| connection.wired || !wired).collect();
                self.networks(&rule, &chosen)
            }
        };
        if all.is_empty() {
            all.push(network("no network that Ragon can set is connected".into(), State::Note));
        }
        all.push(self.later());
        all
    }

    fn read(&mut self, id: &str) -> Result<Option<String>, String> {
        match named(id)? {
            Named::Network(network) => self.ask("Network", vec![("network".into(), Value::str(network))]),
            Named::Rule(connection) => {
                let fields = self.rule_name(&connection);
                self.ask("Rule", fields)
            }
            Named::Later => {
                let fields = self.task();
                self.ask("Task", fields)
            }
        }
    }

    fn write(&mut self, id: &str, value: &str) -> Result<(), String> {
        match (named(id)?, value) {
            (Named::Network(network), "Private") => self.open_network(|id| id.network() == network),
            (Named::Rule(connection), rule) if rule != NO_RULE => self.open_network(|id| *id == connection),
            (Named::Later, ON) => {
                let mut fields = self.task();
                fields.push(("xml".into(), Value::str(task_xml(&self.program))));
                self.ask("TaskOn", fields).map(|_| ())
            }
            // The way back, each only from the value that Ragon gave (the script looks again).
            (Named::Network(network), "Public") => self.ask("Public", vec![("network".into(), Value::str(network))]).map(|_| ()),
            (Named::Rule(connection), NO_RULE) => {
                let rows = self.record()?;
                let words = rows.iter().find(|row| row.id == id).map(|row| row.after.clone()).ok_or("the record does not name the rule")?;
                let mut fields = self.rule_name(&connection);
                fields.push(("words".into(), Value::str(words)));
                self.ask("NoRule", fields).map(|_| ())
            }
            (Named::Later, "off") => {
                let fields = self.task();
                self.ask("TaskOff", fields).map(|_| ())
            }
            _ => Err(format!("{value} is not a value that Ragon sets")),
        }
    }

    fn record(&mut self) -> Result<Vec<Row>, String> {
        let file = self.record_file();
        match std::fs::read_to_string(&file) {
            Ok(text) => read_record(&text).map_err(|why| format!("{}: {why}", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(format!("{}: {e}", file.display())),
        }
    }

    fn keep(&mut self, rows: &[Row]) -> Result<(), String> {
        keep_file(&self.record_file(), (!rows.is_empty()).then(|| record_text(rows)).as_deref())
    }

    /// The scheduled task and a person may come at the same time: the second waits for the first.
    fn lock(&mut self) -> Result<Box<dyn Any>, String> {
        let file = self.folder.join("host.lock");
        let failed = |e: std::io::Error| format!("{}: {e}", file.display());
        std::fs::create_dir_all(&self.folder).map_err(failed)?;
        let lock = std::fs::File::create(&file).map_err(failed)?;
        for _ in 0..60 {
            match lock.try_lock() {
                Ok(()) => return Ok(Box::new(lock)),
                Err(std::fs::TryLockError::WouldBlock) => std::thread::sleep(std::time::Duration::from_millis(500)),
                Err(std::fs::TryLockError::Error(e)) => return Err(failed(e)),
            }
        }
        Err("another set-up is running".into())
    }

    fn guards(&self, id: &str) -> bool {
        id == LATER
    }

    fn no_rights(&mut self) -> Option<String> {
        (!self.administrator).then(|| "this needs administrator rights: open PowerShell with Run as administrator".into())
    }

    fn memory(&mut self) -> Option<&mut dyn Computer> {
        Some(&mut self.memory)
    }

    fn command(&self) -> String {
        "`ragon server setup` in PowerShell as administrator".into()
    }
}

/// `server setup --network-connected`: a network has just been connected, and nobody is asked. What may
/// be done was agreed for it before (see the top of this file); without that yes in the record nothing is.
pub fn connected<M: Computer, R: FnMut(&str) -> Result<String, String>>(node: &mut WindowsNode<M, R>, console: &mut dyn Console) -> i32 {
    let failed = |console: &mut dyn Console, why: &str| {
        console.say(&format!("Nothing was changed: {why}."));
        FAILED
    };
    let _held = match node.lock() {
        Ok(held) => held,
        Err(why) => return failed(console, &why),
    };
    let rows = match node.record() {
        Ok(rows) => rows,
        Err(why) => return failed(console, &why),
    };
    let Ok(rule) = node.service.clone() else { return DONE };
    if !rows.iter().any(|row| row.id == LATER && row.after == ON) {
        return DONE;
    }
    let connections = match Adapter(&mut node.run).connections() {
        Ok(connections) => connections,
        Err(why) => return failed(console, &why),
    };
    let mut settings = Vec::new();
    for connection in connections.into_iter().filter(|connection| connection.wired) {
        let network = connection.id.network();
        let known: Vec<_> = rows.iter().filter(|row| row.id.split(' ').skip(1).any(|word| word == network)).collect();
        let pending = |id: &str| known.iter().any(|row| row.pending && row.id == id);
        if !known.is_empty() && !known.iter().any(|row| row.pending) {
            continue;
        }
        let seen = node.networks(&rule, std::slice::from_ref(&connection));
        // What was right or done and is not so now, the person has changed: their network is left.
        if known.is_empty() || changes(&seen).iter().all(|(setting, _)| pending(&setting.id)) {
            settings.extend(seen);
        }
    }
    // A run that was cut may have made the change and not said so.
    let mut settled = rows.clone();
    for row in settled.iter_mut().filter(|row| row.pending) {
        row.pending = !settings.iter().any(|setting| setting.id == row.id && setting.now == row.after);
    }
    if settled != rows
        && let Err(why) = node.keep(&settled)
    {
        return failed(console, &why);
    }
    let wanted = changes(&settings);
    if wanted.is_empty() || change(&wanted, node, console) { DONE } else { FAILED }
}

/// Replaces the file in one step, or removes it: a cut in the middle leaves the earlier one.
pub fn keep_file(path: &Path, text: Option<&str>) -> Result<(), String> {
    let done = match text {
        Some(text) => path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| {
            let staged = path.with_extension("new");
            let mut file = std::fs::File::create(&staged)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&staged, path)
        }),
        None => match std::fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            done => done,
        },
    };
    done.map_err(|e| format!("{}: {e}", path.display()))
}

/// The model server that the service of this command line offers to the network; or why it offers none.
pub fn served(service: &str, rescue: &str, line: &str) -> Result<Rule, String> {
    let words = crate::installed_node::split_windows(crate::start_guard::read(rescue, service, line).own);
    let at = words.windows(3).position(|three| three == ["server", "run", "--service"]).ok_or("the service is not a node's")?;
    let options = crate::cli::parse(&words[at + 1..])?;
    if options.advertise.is_none() {
        return Err("this node is not offered to other computers".into());
    }
    Rule::new(service, options.engine.first().map_or("", String::as_str), options.port)
}

/// A PC described by a file: `memory` holds the readings of `server memory --plan --readings`. Its
/// networks are not in it.
pub fn from_file(all: &Value) -> Result<impl Node + use<>, String> {
    let memory = Readings::of(all.get("memory").ok_or("the file has no memory")?);
    Ok(WindowsNode {
        administrator: memory.administrator == Some(true),
        memory: FromFile(memory),
        run: |_: &str| Err("these are the readings of a file".into()),
        service: Err("these are the readings of a file".into()),
        program: String::new(),
        folder: PathBuf::new(),
    })
}

/// The uninstall's part: the networks, the rules and the task go back. The memory needs a restart, which
/// the installer offers last (`server setup --restore`). Whether nothing is left to put back.
#[cfg(windows)]
pub fn uninstalled() -> bool {
    /// The installer shows the lines that begin so.
    struct Said;
    impl Console for Said {
        fn ask(&mut self, _: &str) -> Option<String> {
            None
        }
        fn say(&mut self, line: &str) {
            println!("set-up: {}", line.trim_start());
        }
    }
    let mut node = this_pc();
    match node.record() {
        Ok(rows) if rows.is_empty() => true,
        _ => crate::host_setup::put_back(&mut node, &mut Said),
    }
}

#[cfg(windows)]
pub fn this_pc() -> WindowsNode<crate::memory_setup_windows::ThisPc, fn(&str) -> Result<String, String>> {
    use crate::memory_setup_windows::{ThisPc, administrator, powershell, program_files, settings_folder};
    let service = crate::cli::DEFAULT_SERVICE_NAME;
    let folders = program_files().zip(settings_folder());
    let named = folders.is_some();
    let (programs, folder) = folders.unwrap_or_default();
    let served = match crate::windows_service::command_line(service) {
        _ if !named => Err("Windows did not name its folder".into()),
        Ok(Some(line)) => served(service, &crate::start_guard::rescue(), &line),
        Ok(None) => Err("no node is installed".into()),
        Err(e) => Err(format!("the node's service cannot be read: {e}")),
    };
    WindowsNode {
        memory: ThisPc,
        administrator: administrator() == Some(true),
        run: powershell,
        service: served,
        program: programs.join(r"Ragon\current\bin\ragon.exe").display().to_string(),
        folder,
    }
}
