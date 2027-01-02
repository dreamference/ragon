//! `ragon node request`: a node without Python (macOS, Windows) asks a primary to pair with it. The
//! person here picks or types the primary, compares the displayed code with the one the admin sees,
//! and waits; once the admin approved, the same run makes this node a member.
//!
//! The port of dreamference/node/secondary_pairing.py, secondary_pairing_record.py and
//! pairing_completion.py: the same steps, record file, texts and exit codes, except where a text
//! names a command (`ragon`, not `ragon-admin`) or the way to turn on the SSH server. What differs between machines
//! is behind [`ThisNode`]. tests/test_secondary_pairing_native.py runs it against the real primary.

use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ragon_supervisor::json::{self, Value};
use ragon_supervisor::private_file;

use crate::pairing_wire::{self as wire, Fault, PrimaryLink, Wire};
use crate::node_account::NodeFiles;
use crate::primary_pin;

/// How long a primary keeps a request that nobody decided on.
const PENDING_TTL: Duration = Duration::from_secs(600);
const POLL: Duration = Duration::from_secs(2);
const RECORD_FILE: &str = "pairing-request.json";
/// The letters of a comparison code, four groups of four.
const ALPHABET: &str = "ABCDEFGHJKMNPQRSTUVWXYZ23456789";
const PROBE_PREFIX: &str = "probe-";
const PENDING: &str = "pending";
const APPROVED: &str = "approved";
const COMPLETED: &str = "completed";
/// This account's service key, as on Linux (dreamference/node/service_key.py), and how a completion
/// asks for it (join_transport.py).
const SERVICE_KEY_FILE: &str = "service-key";
const SERVICE_KEY: &str = "service_key";
const SERVICE_KEY_WANTED: &str = "wanted";
const SERVICE_KEY_RETRY: &str = "service_key_retry";
const SERVICE_KEY_PREFIX: &str = "sk-ragon-";

const INVALID_STATUS: &str = "The primary returned an invalid pairing status.";
const REFUSED: &str = "The primary refused the pairing request.";
const CANCELLED: &str = "Pairing request cancelled.";
const SWITCHED_OFF: &str = "Node pairing requests are switched off.";
const NOT_CANCELLED: &str = "Stopped waiting. The primary did not confirm cancellation.";
/// The command to go on with, as the messages below name it. Without the flag it is there only while
/// `node_pairing_v2` is on, and an installer starts it whatever that says.
pub const COMMAND: &str = "ragon node request --switched-on";
/// The other client says the same (secondary_pairing.py, KEY_GONE; a test compares them).
const KEY_GONE: &str = "The primary has used this approval, but its SSH key is no longer on this machine. That request is closed here. To pair again, run `ragon node request --switched-on`.";
const UNREADABLE: &str = "Could not read the pairing request. Any pending request will expire on the primary.";
/// The answer with `joining` when this is to be the first machine after all, as on Linux
/// (dreamference/node/secondary_pairing.py), and the words of contracts/install-question.json.
const FIRST_MACHINE: i32 = 4;
const FOUND: &str = "Primaries on this network:";
const NONE_FOUND: &str = "No primary was found on this network. A first machine is listed once its first account is made.";
const OFFER_FIRST: &str = "Make this the first machine instead? [Y/n] ";
const NOT_ALONE: &str = "Pairing requires an installed node without a primary or its own accounts.";
const NO_NODE_ID: &str = "This machine has no node id, by which a primary finds it: --no-advertise leaves it out. \
                          To add it to a cluster, run the installer again without --no-advertise.";
/// The other client says the same (secondary_pairing.py, AT_THE_PRIMARY; a test compares them).
const AT_THE_PRIMARY: &str = "On the primary, `ragon-admin node door` shows whether its door is open, and `ragon-admin node door --install` opens it. Then run `ragon node request --switched-on` again.";
const RUN_AGAIN: &str = "run `ragon node request --switched-on` again to finish it.";
/// How a node that has a primary gets its certificate.
pub(crate) const CERTIFICATE_COMES: &str = "the primary sends one within a day; at once with: ragon-admin node certificates --renew (on the primary)";
const STOPPED: i32 = 130;

/// A primary that advertises itself on this network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Primary {
    pub title: String,
    pub address: String,
    pub port: u16,
    pub node: String,
}

/// The machine the request is for.
pub trait ThisNode {
    /// `[features] node_pairing_v2`.
    fn enabled(&self) -> bool;
    /// Whether a person sits at both ends of this command.
    fn terminal(&self) -> bool;
    /// The account's home, which holds the record, the pin and the certificate.
    fn home(&self) -> &Path;
    fn node_id(&self) -> Option<String>;
    /// The primaries that advertise themselves, without this machine.
    fn primaries(&self) -> Vec<Primary>;
    /// The CA already kept for a primary, if any.
    fn pinned_ca(&self, primary: &str) -> Option<Vec<u8>>;
    /// Replaces the pin after verification, checking again under the pin store's lock.
    fn refresh_ca(&self, primary: &str, certificate: &[u8]) -> Result<(), String>;
    /// The Ed25519 key this machine's SSH server shows: its type and body.
    fn host_key(&self) -> Option<String>;
    /// What to do when there is no such server.
    fn no_ssh_server(&self) -> String;
    /// Where this node's certificate and the pin of its primary are kept.
    ///
    /// # Errors
    /// It cannot be found out.
    fn files(&self) -> Result<NodeFiles, String> {
        Ok(NodeFiles::Own(self.home().into(), self.node_id()))
    }
    /// This account's pairing key, made on first use: the public key's text and the private file.
    fn key(&self) -> Option<(String, PathBuf)>;
    /// The account whose authorized keys the pairing writes.
    fn account(&self) -> String;
    /// The name under which a primary on another network reaches this node, if it has one.
    fn overlay_name(&self) -> Option<String>;
    /// A short digest of a key, which its line in the authorized keys carries.
    fn key_tag(&self, key: &str) -> Result<String, String>;
    /// Lets `key` ask which node this is, and nothing else.
    fn stage(&self, key: &str) -> Result<(), String>;
    /// Gives the staged `key` everything a paired primary may ask.
    fn promote(&self, key: &str) -> Result<(), String>;
    /// Whether `key` is authorised here, in full or staged.
    ///
    /// # Errors
    /// The authorized keys cannot be read.
    fn holds(&self, key: &str) -> Result<bool, String>;
    /// Whether a key authorised in full here is this primary's, or may be: its line names none.
    ///
    /// # Errors
    /// As [`ThisNode::holds`].
    fn lets_in(&self, primary: &str) -> Result<bool, String>;
    /// Removes the line of a staged key.
    fn unstage(&self, tag: &str);
    /// Called once there is something to withdraw or to finish: from then on Ctrl-C sets
    /// [`Console::stop`] instead of ending the program.
    fn catch_interrupts(&self) {}
}

/// Where the person is, and whether they pressed Ctrl-C.
pub struct Console<'a> {
    pub input: &'a mut dyn BufRead,
    pub out: &'a mut dyn Write,
    pub stop: Arc<AtomicBool>,
}

impl Console<'_> {
    fn say(&mut self, text: &str) {
        let _ = writeln!(self.out, "{text}");
    }

    fn show(&mut self, text: &str) {
        let _ = self.out.write_all(text.as_bytes()).and_then(|()| self.out.flush());
    }

    fn said(&mut self, text: &str, code: i32) -> i32 {
        self.say(text);
        code
    }

    /// The person's answer; None at the end of the input or after Ctrl-C.
    fn ask(&mut self, question: &str) -> Option<String> {
        self.show(question);
        let mut line = String::new();
        let read = self.input.read_line(&mut line);
        (matches!(read, Ok(count) if count > 0) && !self.stop.load(Ordering::SeqCst)).then(|| line.trim().to_string())
    }
}

/// What this node keeps of its request, so a stopped command can finish it. The receipt alone can
/// read or finish the request, so the file is this account's only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Record {
    pub address: String,
    pub port: u16,
    pub primary_id: String,
    pub ca_fingerprint: String,
    pub node_id: String,
    pub request_id: String,
    pub receipt: String,
    pub public_key: String,
    pub host_key: String,
    pub ssh_user: String,
    pub overlay_name: String,
    /// The primary's key staged here, from before it could confirm the membership.
    pub probe_tag: String,
    /// The service key that the primary gave, until it is in use. It gives one once.
    pub service_key: String,
    /// It had chosen this primary before it asked.
    pub followed_before: bool,
}

impl Record {
    pub fn path(home: &Path) -> PathBuf {
        home.join(".config").join("dreamference").join(RECORD_FILE)
    }

    /// The open request of `node_id`; None when there is none, or none that can be used.
    pub fn read(home: &Path, node_id: &str) -> Option<Record> {
        let data = json::parse(&std::fs::read_to_string(Record::path(home)).ok()?).ok()?;
        let text = |name: &str| data.get(name).and_then(Value::as_str).map(str::to_string);
        let record = Record {
            address: text("address")?,
            port: data.get("port").and_then(Value::as_u64).and_then(|port| u16::try_from(port).ok())?,
            primary_id: text("primary_id")?,
            ca_fingerprint: text("ca_fingerprint")?,
            node_id: text("node_id")?,
            request_id: text("request_id")?,
            receipt: text("receipt")?,
            public_key: text("public_key")?,
            host_key: text("host_key")?,
            ssh_user: text("ssh_user")?,
            overlay_name: text("overlay_name")?,
            probe_tag: text("probe_tag").unwrap_or_default(),
            service_key: text(SERVICE_KEY).unwrap_or_default(),
            followed_before: data.get("followed_before") == Some(&Value::Bool(true)),
        };
        (record.node_id == node_id).then_some(record)
    }

    pub fn save(&self, home: &Path) -> io::Result<()> {
        let mut fields = object(&[
            ("address", &self.address),
            ("primary_id", &self.primary_id),
            ("ca_fingerprint", &self.ca_fingerprint),
            ("node_id", &self.node_id),
            ("request_id", &self.request_id),
            ("receipt", &self.receipt),
            ("public_key", &self.public_key),
            ("host_key", &self.host_key),
            ("ssh_user", &self.ssh_user),
            ("overlay_name", &self.overlay_name),
            ("probe_tag", &self.probe_tag),
            (SERVICE_KEY, &self.service_key),
        ]);
        fields.set("followed_before", Value::Bool(self.followed_before));
        fields.set("port", Value::num(self.port));
        private_file::write(&Record::path(home), fields.to_json().as_bytes())
    }

    fn clear(home: &Path) {
        let _ = std::fs::remove_file(Record::path(home));
    }
}

/// Where this account keeps its node's service key.
pub fn service_key_path(home: &Path) -> PathBuf {
    home.join(".config").join("dreamference").join(SERVICE_KEY_FILE)
}

fn has_service_key(home: &Path) -> bool {
    std::fs::read_to_string(service_key_path(home)).is_ok_and(|key| is_service_key(key.trim()))
}

fn is_service_key(key: &str) -> bool {
    key.starts_with(SERVICE_KEY_PREFIX) && key.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn object(fields: &[(&str, &str)]) -> Value {
    Value::Object(fields.iter().map(|(name, text)| (name.to_string(), Value::str(*text))).collect())
}

fn text<'a>(answer: &'a Value, name: &str) -> &'a str {
    answer.get(name).and_then(Value::as_str).unwrap_or_default()
}

fn printable(text: &str) -> String {
    text.chars().filter(|c| !c.is_control() && !is_format_character(*c)).collect()
}

/// Characters that change how a line is shown without showing themselves (bidirectional overrides,
/// zero-width marks): a name on the network may not use them.
fn is_format_character(c: char) -> bool {
    matches!(c, '\u{ad}' | '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
}

fn is_code(code: &str) -> bool {
    let groups: Vec<&str> = code.split('-').collect();
    groups.len() == 4 && groups.iter().all(|group| group.len() == 4 && group.chars().all(|c| ALPHABET.contains(c)))
}

/// The primary's answer that it keeps no such request.
fn is_missing(status: u16, answer: &Value) -> bool {
    status == 404 && answer.get("error").is_some_and(|error| text(error, "code") == "request_missing")
}

/// How the wait for the admin ended.
struct Decision {
    message: String,
    code: i32,
    /// Whether the request is over, so that nothing is left to finish.
    over: bool,
}

impl Decision {
    fn new(message: &str, code: i32, over: bool) -> Decision {
        Decision { message: message.into(), code, over }
    }
}

/// The last call of an attempt to finish: its path, the status it had, and whether the primary said
/// that its network has no advert of this node.
type LastAnswer = Option<(&'static str, u16, bool)>;

/// One run of the command.
pub struct Flow<'a> {
    node: &'a dyn ThisNode,
    files: Result<NodeFiles, String>,
    console: Console<'a>,
    poll: Duration,
    pending_ttl: Duration,
    /// A primary's door, and the model port that one without a door answers at.
    ports: (u16, u16),
    joining: bool,
    /// An installer runs this, which asks for no service key.
    installer: bool,
    /// Why this node did not take the certificate that a finished pairing gave it.
    declined: Option<String>,
    /// The primary has the membership, and its key is not here: only a new request pairs.
    key_gone: bool,
    /// Why the service key that the primary gave is not in use yet.
    key_waits: Option<String>,
}

impl<'a> Flow<'a> {
    pub fn new(node: &'a dyn ThisNode, console: Console<'a>) -> Flow<'a> {
        Flow { node, files: node.files(), console, poll: POLL, pending_ttl: PENDING_TTL, ports: (wire::DOOR_PORT, wire::DEFAULT_PORT), declined: None, key_gone: false, key_waits: None, joining: false, installer: false }
    }

    fn files(&self) -> Result<&NodeFiles, String> {
        self.files.as_ref().map_err(String::clone)
    }

    /// The primary this node follows ([`NodeFiles::follows`]).
    fn follows(&self) -> Result<Option<String>, String> {
        self.files()?.follows()
    }

    /// The same flow with other waits (tests).
    pub fn waiting(self, poll: Duration, pending_ttl: Duration) -> Flow<'a> {
        Flow { poll, pending_ttl, ..self }
    }

    /// The same flow with a primary's door and model port elsewhere (tests).
    pub fn at_ports(self, door: u16, model: u16) -> Flow<'a> {
        Flow { ports: (door, model), ..self }
    }

    /// The installer was answered "Add to my cluster": with no primary found this offers to make the
    /// machine a first one instead (4), and 0 is a member only.
    pub fn joining(self) -> Flow<'a> {
        Flow { joining: true, ..self }
    }

    /// Runs the request: 0 once this node is a member or the person skipped it, 1 when it failed,
    /// 130 when they stopped it. With `installer` it asks first, and a machine that cannot ask for
    /// a pairing is skipped without a word.
    pub fn run(mut self, installer: bool) -> i32 {
        self.installer = installer;
        let id = self.node.node_id();
        let record = id.as_deref().and_then(|id| Record::read(self.node.home(), id));
        let record = record.map(|record| self.without_former_key(record));
        let id = match self.available(id, record.as_ref()) {
            Ok(id) => id,
            Err(_) if installer => return 0,
            Err(problem) => return self.console.said(&problem, 1),
        };
        if let Some(record) = record
            && let Some(finished) = self.resume(record)
        {
            return finished;
        }
        match self.open(id.as_deref(), installer) {
            Ok((link, record)) => self.request(&link, record),
            Err(Ending::Exit(code)) => code,
            Err(Ending::Stopped) => self.console.said("\nPairing cancelled.", STOPPED),
            Err(Ending::Failed) => self.console.said("Could not prepare this machine's pairing key.", 1),
        }
    }

    /// This node's id, or why it cannot ask. A node that joins may have none: it can still be the first
    /// machine, and only a request needs the id.
    fn available(&self, id: Option<String>, record: Option<&Record>) -> Result<Option<String>, String> {
        if !self.node.enabled() {
            return Err(SWITCHED_OFF.into());
        }
        let follows = self.follows().map_err(|reason| format!("This machine cannot ask for a pairing: {}.", printable(&reason)))?;
        // Stopped after the last step but one: this node follows the primary of its open request.
        let finishing = record.is_some_and(|record| follows.as_ref() == Some(&record.primary_id));
        // The approval brings the service key that this node lacks. An installer does not ask for it.
        let keyless = record.is_none()
            && !self.installer
            && !self.joining
            && follows.as_deref().is_some_and(wire::is_node_id)
            && !has_service_key(self.node.home());
        let id = id.filter(|id| wire::is_node_id(id));
        if (id.is_none() && !self.joining) || (follows.is_some() && !(finishing || keyless)) {
            return Err(NOT_ALONE.into());
        }
        if self.node.terminal() { Ok(id) } else { Err("Open a terminal to request pairing.".into()) }
    }

    /// The record without the service key of a primary that this node has left for another one.
    fn without_former_key(&self, mut record: Record) -> Record {
        let left = self.follows().is_ok_and(|primary| primary.is_some_and(|primary| primary != record.primary_id));
        if left && !record.service_key.is_empty() {
            record.service_key.clear();
            if record.save(self.node.home()).is_err() {
                Record::clear(self.node.home());
            }
        }
        record
    }

    /// Asks for the primary and checks both ends.
    fn open(&mut self, id: Option<&str>, installer: bool) -> Result<(PrimaryLink, Record), Ending> {
        if installer {
            let answer = self.console.ask("Request pairing with an existing primary? [y/N] ").ok_or(Ending::Stopped)?;
            if !["y", "yes"].contains(&answer.to_lowercase().as_str()) {
                return Err(Ending::Exit(0));
            }
        }
        let primaries = if self.joining { Some(self.node.primaries()) } else { None };
        if primaries.as_ref().is_some_and(Vec::is_empty) {
            self.console.say(NONE_FOUND);
            let answer = self.console.ask(OFFER_FIRST).ok_or(Ending::Stopped)?;
            if ["", "y", "yes"].contains(&answer.to_lowercase().as_str()) {
                return Err(Ending::Exit(FIRST_MACHINE));
            }
        }
        let Some(id) = id else { return Err(Ending::Exit(self.console.said(NO_NODE_ID, 1))) };
        let Some(host_key) = self.node.host_key() else {
            let missing = self.node.no_ssh_server();
            return Err(Ending::Exit(self.console.said(&missing, 1)));
        };
        let primaries = primaries.unwrap_or_else(|| self.node.primaries());
        let (address, ports, expected) = self.choose(&primaries)?;
        // Read again: the person may have turned it off while the questions stood there.
        if !self.node.enabled() {
            return Err(Ending::Exit(self.console.said(SWITCHED_OFF, 1)));
        }
        let (link, port) = self.reach(&address, &ports, expected.as_deref())?;
        let follows = self.follows().map_err(|_| Ending::Failed)?;
        if let Some(primary) = follows.as_ref().filter(|primary| **primary != link.node) {
            return Err(Ending::Exit(self.console.said(&other_primary(primary), 1)));
        }
        let (public_key, _) = self.node.key().ok_or(Ending::Failed)?;
        let record = Record {
            address,
            port,
            primary_id: link.node.clone(),
            ca_fingerprint: link.ca_fingerprint.clone(),
            node_id: id.into(),
            request_id: String::new(),
            receipt: receipt().ok_or(Ending::Failed)?,
            public_key,
            host_key,
            ssh_user: self.node.account(),
            overlay_name: self.node.overlay_name().unwrap_or_default(),
            probe_tag: String::new(),
            service_key: String::new(),
            followed_before: follows.is_some(),
        };
        Ok((link, record))
    }

    /// Verifies the primary at the first of `ports` where it can be; says why when at none. Each port
    /// has to pass the whole check by itself, so a failed one makes no other weaker.
    fn reach(&mut self, address: &str, ports: &[u16], expected: Option<&str>) -> Result<(PrimaryLink, u16), Ending> {
        let mut causes = String::new();
        for (index, &port) in ports.iter().enumerate() {
            if ports[..index].contains(&port) {
                continue;
            }
            match PrimaryLink::connect(address, port, expected, None, &|id| self.node.pinned_ca(id), &|id, pem| self.node.refresh_ca(id, pem), &self.console.stop) {
                Ok(link) => return Ok((link, port)),
                Err(Fault::Stopped) => return Err(Ending::Stopped),
                Err(fault) => {
                    let door = if port == self.ports.0 { " (its door)" } else { "" };
                    causes.push_str(&format!("  port {port}{door}: {}\n", printable(&fault.to_string())));
                }
            }
        }
        let said = format!("Could not verify the primary at {address}.\n{causes}{AT_THE_PRIMARY}");
        Err(Ending::Exit(self.console.said(&said, 1)))
    }

    /// The primary to ask: its address, the ports to ask it at, and its id when it is a listed one.
    fn choose(&mut self, primaries: &[Primary]) -> Result<(String, Vec<u16>, Option<String>), Ending> {
        let (door, model) = self.ports;
        if self.joining && !primaries.is_empty() {
            self.console.say(FOUND);
        }
        for (index, primary) in primaries.iter().enumerate() {
            // Service names are network data: they may not steer the terminal.
            self.console.say(&format!("  {}. {} ({})", index + 1, printable(&primary.title), printable(&primary.address)));
        }
        loop {
            let choice = self
                .console
                .ask("Choose a primary by number or enter its domain, address or overlay name (Enter to cancel): ")
                .ok_or(Ending::Stopped)?;
            if choice.is_empty() {
                return Err(Ending::Exit(i32::from(self.joining)));
            }
            if choice.len() <= 6 && choice.bytes().all(|b| b.is_ascii_digit()) {
                let picked = choice.parse::<usize>().ok().and_then(|number| primaries.get(number.checked_sub(1)?));
                if let Some(primary) = picked {
                    return Ok((primary.address.clone(), vec![door, primary.port], Some(primary.node.clone())));
                }
            } else if let Some((address, port)) = wire::typed(&choice) {
                // One without a door, from before 0.9.12, answers at the model port.
                return Ok((address.into(), port.map_or_else(|| vec![door, model], |port| vec![port]), None));
            }
            self.console.say("Choose a listed number or enter a host name or IP address.");
        }
    }

    /// Sends the request and waits for the admin.
    fn request(&mut self, link: &dyn Wire, mut record: Record) -> i32 {
        self.node.catch_interrupts();
        let fields = object(&[("receipt", &record.receipt), ("node_id", &record.node_id), ("public_key", &record.public_key)]);
        let (status, answer) = match link.call("POST", wire::REQUESTS_PATH, &fields) {
            Ok(answered) => answered,
            // It may have arrived: the receipt withdraws it.
            Err(Fault::Stopped) => {
                let (message, code) = self.cancel(link, &record);
                return self.console.said(message, code);
            }
            Err(_) => return self.console.said(UNREADABLE, 1),
        };
        if status != 201 {
            let reason = match status {
                404 => " Request pairing is off on the primary.",
                409 => " An earlier request is still open for up to ten minutes.",
                429 => " Five requests already wait on the primary.",
                _ => "",
            };
            return self.console.said(&format!("{REFUSED}{reason}"), 1);
        }
        let code = text(&answer, "code").to_string();
        record.request_id = text(&answer, "id").into();
        // Kept before the wait: a closed terminal does not lose an approval that comes later.
        if text(&answer, "status") != PENDING || record.request_id.is_empty() || !is_code(&code) || record.save(self.node.home()).is_err() {
            return self.console.said(UNREADABLE, 1);
        }
        self.decide(link, record, &code)
    }

    /// Shows the code until the admin decides, then finishes an approved pairing.
    fn decide(&mut self, link: &dyn Wire, record: Record, code: &str) -> i32 {
        let display = format!("Comparison code: {code} (Ctrl-C to cancel)");
        self.console.show(&format!("Waiting for admin approval.\n{display}"));
        let decision = match self.wait(link, &record, code) {
            Ok(decision) => decision,
            Err(Fault::Stopped) => {
                let (message, code) = self.cancel(link, &record);
                Decision::new(message, code, message == CANCELLED)
            }
            Err(_) => Decision::new(UNREADABLE, 1, false),
        };
        self.console.show(&format!("\r{}\r", " ".repeat(display.len())));
        self.console.say(&decision.message);
        if decision.code == 0 {
            return self.finish(link, record, false);
        }
        if decision.over {
            Record::clear(self.node.home());
        }
        decision.code
    }

    fn wait(&self, link: &dyn Wire, record: &Record, code: &str) -> Result<Decision, Fault> {
        let deadline = Instant::now() + self.pending_ttl;
        let receipt = object(&[("receipt", &record.receipt)]);
        while Instant::now() < deadline {
            self.pause(self.poll.min(deadline.saturating_duration_since(Instant::now())))?;
            let (status, answer) = match link.call("POST", wire::STATUS_PATH, &receipt) {
                Ok(answered) => answered,
                Err(Fault::Network(_)) => continue,
                Err(other) => return Err(other),
            };
            if status >= 500 {
                continue;
            }
            if is_missing(status, &answer) {
                break;
            }
            if status != 200 || text(&answer, "id") != record.request_id {
                return Ok(Decision::new(REFUSED, 1, true));
            }
            match text(&answer, "status") {
                APPROVED => return Ok(Decision::new("Pairing request approved.", 0, false)),
                PENDING if text(&answer, "code") == code => {}
                _ => return Ok(Decision::new(INVALID_STATUS, 1, true)),
            }
        }
        Ok(Decision::new("Pairing request expired.", 1, true))
    }

    /// Waits `time`, or less when the person stops it.
    fn pause(&self, time: Duration) -> Result<(), Fault> {
        let end = Instant::now() + time;
        loop {
            if self.console.stop.load(Ordering::SeqCst) {
                return Err(Fault::Stopped);
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(50)));
        }
    }

    fn cancel(&self, link: &dyn Wire, record: &Record) -> (&'static str, i32) {
        // The stop was for the wait; a second Ctrl-C ends this call too.
        self.console.stop.store(false, Ordering::SeqCst);
        match link.call("DELETE", wire::REQUESTS_PATH, &object(&[("receipt", &record.receipt)])) {
            Ok((200, _)) => (CANCELLED, STOPPED),
            _ => (NOT_CANCELLED, STOPPED),
        }
    }

    /// Goes on with this node's open request; None when it is over and a new one may start.
    fn resume(&mut self, record: Record) -> Option<i32> {
        self.node.catch_interrupts();
        self.console.say(&format!("Continuing the pairing request sent to {}.", printable(&record.address)));
        let link = PrimaryLink::connect(
            &record.address,
            record.port,
            Some(&record.primary_id),
            Some(&record.ca_fingerprint),
            &|id| self.node.pinned_ca(id),
            &|id, pem| self.node.refresh_ca(id, pem),
            &self.console.stop,
        );
        let asked = link.and_then(|link| link.call("POST", wire::STATUS_PATH, &object(&[("receipt", &record.receipt)])).map(|answered| (link, answered)));
        let (link, (status, answer)) = match asked {
            Ok(asked) => asked,
            Err(Fault::Stopped) => return Some(self.console.said(&format!("\nStopped. The request stays open: {RUN_AGAIN}"), STOPPED)),
            Err(fault) => {
                let path = Record::path(self.node.home());
                let message = format!(
                    "The primary did not answer as before (port {}: {}). When it is back, {RUN_AGAIN} To start over instead, delete {}.",
                    record.port,
                    printable(&fault.to_string()),
                    path.display()
                );
                return Some(self.console.said(&message, 1));
            }
        };
        if is_missing(status, &answer) {
            return self.over(&link, record);
        }
        Some(self.go_on(&link, record, status, &answer))
    }

    /// The primary keeps the request no longer: this node joined earlier, or it expired.
    fn over(&mut self, link: &dyn Wire, record: Record) -> Option<i32> {
        let follows = self.follows().is_ok_and(|primary| primary.as_ref() == Some(&record.primary_id));
        // It followed this primary before it asked, and goes on to: only the service key is an answer.
        let unanswered = record.followed_before
            && !(has_service_key(self.node.home()) && self.node.lets_in(&record.primary_id) == Ok(true));
        let follows = follows && !unanswered;
        // Without its key that primary cannot use this node, which then asks anew.
        let member = match follows.then(|| self.node.lets_in(&record.primary_id)) {
            Some(Ok(false)) => self.files().and_then(|files| files.unfollow(&record.primary_id)).map(|()| false),
            Some(answer) => answer,
            None => Ok(false),
        };
        let member = match member {
            Ok(member) => member,
            Err(reason) => return Some(self.console.said(&not_finished(&reason), 1)),
        };
        if member {
            if let Some(reason) = self.uncertified() {
                return Some(self.console.said(&not_complete(&record, &reason), 1));
            }
            Record::clear(self.node.home());
            return Some(self.console.said(&joined(&record), 0));
        }
        // Refused now, which also takes back a key that an earlier attempt staged here.
        self.finish(link, record, true);
        Record::clear(self.node.home());
        self.console.say("That request expired.");
        None
    }

    fn go_on(&mut self, link: &dyn Wire, record: Record, status: u16, answer: &Value) -> i32 {
        if status == 200 && text(answer, "id") == record.request_id {
            if text(answer, "status") == APPROVED {
                return self.finish(link, record, false);
            }
            let code = text(answer, "code");
            if is_code(code) {
                return self.decide(link, record, code);
            }
        }
        if status >= 500 {
            return self.console.said(&format!("The primary is not ready (status {status}). Please {RUN_AGAIN}"), 1);
        }
        self.unstage(&record);
        Record::clear(self.node.home());
        self.console.said(REFUSED, 1)
    }

    /// Makes this node a member of the primary that approved it, or says what is missing.
    fn finish(&mut self, link: &dyn Wire, mut record: Record, quiet: bool) -> i32 {
        let mut last: LastAnswer = None;
        let (message, code) = match self.complete(link, &mut record, &mut last) {
            Ok(true) if self.key_waits.is_some() => (key_waits(&self.key_waits.take().unwrap_or_default()), 1),
            Ok(true) => match self.declined.take() {
                None => (joined(&record), 0),
                Some(reason) => (not_complete(&record, &reason), 1),
            },
            Ok(false) if self.key_gone => (KEY_GONE.into(), 1),
            Ok(false) => (unfinished(last, &record), 1),
            Err(Fault::Stopped) => (format!("\nStopped. The approval stands: {RUN_AGAIN}"), STOPPED),
            Err(fault) => (not_finished(&fault.to_string()), 1),
        };
        // 400 and 404: the primary no longer knows this approval.
        let refused = last.is_some_and(|(_, status, _)| matches!(status, 400 | 404));
        if refused {
            self.unstage(&record);
        }
        if code == 0 || refused || self.key_gone {
            Record::clear(self.node.home());
        }
        if quiet { code } else { self.console.said(&message, code) }
    }

    fn unstage(&self, record: &Record) {
        if record.probe_tag.starts_with(PROBE_PREFIX) {
            self.node.unstage(&record.probe_tag);
        }
    }

    /// Lets the primary find this node over SSH, proves the submitted key, and once the primary has
    /// confirmed the membership follows it. The primary's key can do nothing here before that.
    fn complete(&mut self, link: &dyn Wire, record: &mut Record, last: &mut LastAnswer) -> Result<bool, Fault> {
        let home = self.node.home().to_path_buf();
        let Ok(_turn) = primary_pin::lock(&Record::path(&home).with_extension("lock")) else { return Ok(false) };
        if self.follows().map_or(true, |primary| primary.is_some_and(|primary| primary != record.primary_id)) {
            return Ok(false);
        }
        let Some((_, private_key)) = self.node.key() else { return Ok(false) };
        let overlay = Some(record.overlay_name.as_str()).filter(|name| !name.is_empty());
        let mut fields = object(&[
            ("id", &record.request_id),
            ("receipt", &record.receipt),
            ("node_id", &record.node_id),
            ("public_key", &record.public_key),
            ("primary_id", &record.primary_id),
        ]);
        let mut post = |path: &'static str, fields: &Value| {
            let answered = link.call("POST", path, fields)?;
            *last = Some((path, answered.0, text(&answered.1, "reason") == wire::NOT_ADVERTISED));
            Ok(answered)
        };
        let (mut status, mut answer) = post(wire::PREPARE_PATH, &fields)?;
        if status != 200 || text(&answer, "id") != record.request_id {
            return Ok(false);
        }
        let key = text(&answer, "key").to_string();
        // Checked before the key counts: it is this primary's, made for this node, and no other is followed.
        let admissible = self.files().and_then(|files| files.admissible(&key));
        if key.split_whitespace().count() < 3 || admissible.as_ref() != Ok(&record.primary_id) {
            return Ok(false);
        }
        let earlier = text(&answer, "status") == COMPLETED;
        let approved = text(&answer, "status") == APPROVED;
        // A node that joins asks also when it holds a key, which may be a former primary's.
        let wants_key = record.service_key.is_empty() && !(record.followed_before && has_service_key(&home));
        let recover = earlier && wants_key && answer.get(SERVICE_KEY_RETRY) == Some(&Value::Bool(true));
        if approved {
            let Ok(tag) = self.node.key_tag(&key) else { return Ok(false) };
            record.probe_tag = format!("{PROBE_PREFIX}{tag}");
            if record.save(&home).is_err() || self.node.stage(&key).is_err() {
                return Ok(false);
            }
        }
        if approved || recover {
            let signed = std::fs::read_to_string(private_key).ok().and_then(|key| {
                let r = &*record;
                let values: [&str; 7] = [&r.request_id, &r.receipt, &r.primary_id, &r.node_id, &r.public_key, &r.host_key, &r.ssh_user];
                let mut signed: Vec<_> = values.into_iter().map(Some).chain([overlay]).collect();
                if recover {
                    signed.push(Some(SERVICE_KEY_RETRY));
                }
                wire::proof(&key, &signed)
            });
            let Some(proof) = signed else { return Ok(false) };
            fields.set("host_key", Value::str(&record.host_key));
            fields.set("ssh_user", Value::str(&record.ssh_user));
            if let Some(name) = overlay {
                fields.set("overlay_name", Value::str(name));
            }
            fields.set("proof", Value::str(proof));
            match self.files().and_then(NodeFiles::certificate_request) {
                Ok(request) => fields.set("certificate_request", Value::str(request)),
                Err(reason) => self.console.say(&format!("No cluster certificate could be asked for: {reason}")),
            }
            if wants_key {
                fields.set(SERVICE_KEY, Value::str(if recover { SERVICE_KEY_RETRY } else { SERVICE_KEY_WANTED }));
            }
            (status, answer) = post(wire::COMPLETE_PATH, &fields)?;
        }
        if status != 200 || text(&answer, "status") != COMPLETED || text(&answer, "id") != record.request_id {
            return Ok(false);
        }
        // Before the steps that may fail here: the primary gives no second one.
        let given = text(&answer, SERVICE_KEY);
        if is_service_key(given) {
            record.service_key = given.into();
            if let Err(error) = record.save(&home) {
                self.console.say(&format!("The service key could not be kept for another run: {error}"));
            }
        }
        // The pin and the full key go together: neither stays without the other. The service key is
        // used from then on, and no other primary can be chosen before it is in its place.
        let mut stored = Ok(());
        let kept = self.files().and_then(|files| {
            files.keep(&key, || {
                self.node.promote(&key)?;
                stored = store_service_key(&home, &record.service_key);
                Ok(())
            })
        });
        if kept.is_err() {
            *record = self.without_former_key(record.clone());
            if self.node.holds(&key) == Ok(false) {
                // Nor does this node follow a primary that it does not let in: it could not ask again.
                self.files().and_then(|files| files.unfollow(&record.primary_id)).map_err(Fault::Invalid)?;
                self.key_gone = true;
            }
            return Ok(false);
        }
        self.declined = if earlier && !recover { self.uncertified() } else { self.install_certificate(&answer) };
        self.key_waits = stored.err();
        if self.key_waits.is_none() && !record.service_key.is_empty() {
            // Used once: a later run does not put it back over a newer one.
            record.service_key.clear();
            let _ = record.save(&home);
        }
        if self.key_waits.is_none() && !has_service_key(&home) {
            self.console.say(&without_service_key(&record.node_id, &home));
        }
        Ok(true)
    }

    /// Why this node, which follows its primary, is not its member yet; None when it is.
    fn uncertified(&self) -> Option<String> {
        match self.files().and_then(|files| files.certified()) {
            Ok(true) => None,
            Ok(false) => Some(format!("it holds no cluster certificate; {CERTIFICATE_COMES}")),
            Err(reason) => Some(reason),
        }
    }

    /// Installs the certificate that came with the answer. Returns why this node did not take it;
    /// an answer without one is no fault of the node, and the pairing stands.
    fn install_certificate(&mut self, answer: &Value) -> Option<String> {
        let warning = text(answer, "warning");
        if !warning.is_empty() {
            self.console.say(&format!("Paired, but on the primary: {}", printable(warning)));
        }
        let (certificate, trust) = (text(answer, "certificate"), text(answer, "trust"));
        if certificate.is_empty() || trust.is_empty() {
            self.console.say("Paired without a cluster certificate; the primary tries again every day.");
            return None;
        }
        self.files().and_then(|files| files.install_paired(certificate, trust)).err()
    }
}

/// Why nothing was sent.
enum Ending {
    Exit(i32),
    Stopped,
    Failed,
}

impl From<Fault> for Ending {
    fn from(fault: Fault) -> Ending {
        if fault == Fault::Stopped { Ending::Stopped } else { Ending::Failed }
    }
}

/// Puts the service key of a confirmed pairing in use; nothing for an empty one.
fn store_service_key(home: &Path, key: &str) -> Result<(), String> {
    if key.is_empty() {
        return Ok(());
    }
    private_file::write(&service_key_path(home), format!("{key}\n").as_bytes()).map_err(|error| error.to_string())
}

/// The other client says the same (secondary_pairing.py, OTHER_PRIMARY).
fn other_primary(primary: &str) -> String {
    format!("This machine follows another primary ({}). Only that one can give it its service key: choose it.", printable(primary))
}

/// The primary gave the service key, and it is not in its place.
fn key_waits(reason: &str) -> String {
    format!(
        "The primary accepted this machine, but its service key could not be stored here ({}). \
         Check that ~/.config/dreamference can be written; then {RUN_AGAIN}",
        printable(reason)
    )
}

/// What the admin can do for a paired node that got no key (pairing_completion.py says the same).
fn without_service_key(node_id: &str, home: &Path) -> String {
    let account = format!("ragon-node-{}", node_id.replace('-', "").chars().take(8).collect::<String>().to_lowercase());
    format!(
        "Paired without a service key: the primary gives a node its key once. An admin can make a new one there: \
         `ragon-admin node user key {account} --name node` (if that name is taken, first the same with \
         `--revoke node` in place of `--name node`). Put the key in {}, readable by you alone.",
        service_key_path(home).display()
    )
}

/// The private word that alone can read, finish or withdraw a request: 32 random bytes in hex.
fn receipt() -> Option<String> {
    let mut bytes = [0u8; 32];
    aws_lc_rs::rand::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn joined(record: &Record) -> String {
    format!("This machine is now a member. Its primary is {}.", printable(&record.address))
}

/// The primary counts this machine as its node, which has no certificate to serve it with.
fn not_complete(record: &Record, reason: &str) -> String {
    format!(
        "The pairing is not complete. This machine follows {}, but its cluster certificate is not installed: {}. \
         Until it is, the primary cannot use this machine, and its ports stay open to the network. Then {RUN_AGAIN}",
        printable(&record.address),
        printable(reason)
    )
}

fn not_finished(reason: &str) -> String {
    format!("The pairing is not finished ({}). Please {RUN_AGAIN}", printable(reason))
}

/// Names what failed and how to go on, from the last answer of the primary.
fn unfinished(last: LastAnswer, record: &Record) -> String {
    match last {
        // Nothing was asked: the obstacle is on this machine.
        None => format!(
            "This machine cannot join that primary: it already has another one, or its own key cannot be read. \
             Check ~/.ssh and ~/.config/dreamference; then {RUN_AGAIN}"
        ),
        Some((_, 400 | 404, _)) => "The primary no longer accepts this approval; it is valid for ten minutes. \
                                 Run `ragon node request --switched-on` again to send a new request."
            .into(),
        Some((wire::PREPARE_PATH, 409, _)) => format!(
            "The primary still lists this machine from an earlier pairing. On the primary, run \
             `ragon-admin node remove {} --local-only`; then, here, {RUN_AGAIN}",
            record.node_id
        ),
        Some((_, 409, true)) => format!(
            "The primary does not find this machine on its network, so it did not try SSH. Check that Ragon's node \
             service runs here, that this node was not set up with --no-advertise, and that both machines are on one \
             network that passes multicast (mDNS); then {RUN_AGAIN}"
        ),
        Some((_, 409, _)) => format!(
            "The primary could not log in to this machine over SSH. Check that the SSH server runs here on port 22 \
             and that the primary's network reaches it; then {RUN_AGAIN}"
        ),
        Some((_, 200, _)) => format!(
            "The primary accepted this machine, but its key or its settings could not be stored here. \
             Check that ~/.ssh and ~/.config/dreamference can be written; then {RUN_AGAIN}"
        ),
        Some((_, status, _)) => format!("The primary could not finish the pairing (status {status}). Please {RUN_AGAIN}"),
    }
}

#[cfg(test)]
#[path = "pairing_request_tests.rs"]
mod tests;
