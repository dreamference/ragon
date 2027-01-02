//! The watchdog's own Matrix sender (spec W7, tracker #200). It uses no account, web or bridge
//! service: the key and the recipients are files in the watchdog's protected folder, and the
//! homeserver is an address on this machine, so a send looks up no name.
//!
//! Every attempt passes [`Sender::permit`] again, so a policy, key or recipient changed between
//! two attempts stops the next one. Sending never touches the repair ledger.

use crate::{Role, Settings};
use ragon_airgapped::{FileRead, Level, read_file, resolve_read};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const ATTEMPT_LIMIT: u8 = 5;
/// The wait after each failed attempt but the last.
pub const RETRY_WAITS_S: [u64; ATTEMPT_LIMIT as usize - 1] = [15, 60, 300, 900];
/// The longest wait the homeserver can ask for.
pub const RETRY_AFTER_LIMIT_S: u64 = 3600;
/// A recipient snapshot authorizes nobody once it is older than this, whatever expiry it names.
pub const SNAPSHOT_AGE_S: u64 = 24 * 3600;
const ALERT_LIMIT: usize = 16;
const FILE_LIMIT: u64 = 64 * 1024;
/// Below the sample gap that would break recovery evidence.
const SEND_DEADLINE: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub enum Kind {
    Test,
    /// The watchdog stopped repairing and only alerts.
    Attention,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Attention => "attention",
        }
    }

    /// Fixed text: no host, service or account name, and nothing read from a log.
    fn text(self) -> &'static str {
        match self {
            Self::Test => "Ragon watchdog: this is a test alert.",
            Self::Attention => {
                "Ragon watchdog: the primary needs attention. \
                 Open http://127.0.0.1:3197/ on the primary to see its state."
            }
        }
    }
}

/// Why nothing may be sent now. The alert stays pending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Airgapped,
    PolicyUnreadable,
    KeyUnavailable,
    KeyExpired,
    /// The homeserver no longer accepts this key. Only a key with a new id lifts it.
    KeyRefused,
    RecipientsUnavailable,
    RecipientsStale,
    NoRecipient,
    /// The record of earlier attempts cannot be read or written, so retries have no bound.
    JournalUnavailable,
    /// Another watchdog keeps the record and sends from it.
    OtherSender,
}

impl Held {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Airgapped => "air-gap is on",
            Self::PolicyUnreadable => "the air-gap policy cannot be read",
            Self::KeyUnavailable => "the sender key is missing or not protected",
            Self::KeyExpired => "the sender key has expired",
            Self::KeyRefused => "the homeserver refused the sender key",
            Self::RecipientsUnavailable => "the recipient list is missing or not protected",
            Self::RecipientsStale => "the recipient list is out of date",
            Self::NoRecipient => "no administrator is authorized to receive alerts",
            Self::JournalUnavailable => "the alert record cannot be used",
            Self::OtherSender => "another watchdog sends the alerts",
        }
    }
}

/// Files the sender reads again before each attempt, and the one it writes.
#[derive(Clone, Debug)]
pub struct Paths {
    /// The machine's configuration files that can set the air-gap; the strictest wins. The first
    /// is the one that turned the watchdog on, so it must exist.
    pub configs: Vec<PathBuf>,
    pub key: PathBuf,
    pub recipients: PathBuf,
    pub journal: PathBuf,
}

/// The sender's own Matrix login. No `Debug`: it holds the access token.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Key {
    /// Names this key and no other; a replacement needs a new one.
    id: String,
    homeserver: String,
    access_token: String,
    expires_at: u64,
}

impl Key {
    /// The homeserver's address, if this key may be used at `now`.
    fn check(&self, now: u64) -> Result<SocketAddr, Held> {
        let homeserver = loopback(&self.homeserver).ok_or(Held::KeyUnavailable)?;
        let token = !self.access_token.is_empty()
            && self
                .access_token
                .bytes()
                .all(|byte| byte.is_ascii_graphic());
        if self.id.is_empty() || !token {
            return Err(Held::KeyUnavailable);
        }
        if self.expires_at <= now {
            return Err(Held::KeyExpired);
        }
        Ok(homeserver)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    issued_at: u64,
    expires_at: u64,
    recipients: Vec<Recipient>,
}

impl Snapshot {
    fn check(&self, now: u64) -> Result<(), Held> {
        let fresh = now
            .checked_sub(self.issued_at)
            .is_some_and(|age| age < SNAPSHOT_AGE_S);
        if !fresh || self.expires_at <= now {
            return Err(Held::RecipientsStale);
        }
        Ok(())
    }
}

/// What the setup puts into the watchdog's folder, checked as the sender checks it before a send.
/// An error never repeats any of it: it holds the access token.
pub struct Provision {
    key: Option<Key>,
    recipients: Option<Snapshot>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Given {
    sender: Option<Key>,
    recipients: Option<Snapshot>,
}

impl Provision {
    /// Read `{"sender": …, "recipients": …}`, each in the form of its file. Either may be missing.
    /// A list without a recipient is taken: it authorizes nobody any more.
    ///
    /// # Errors
    /// Not in that form, or the sender would not use it now.
    pub fn read(text: &[u8], now: u64) -> io::Result<Self> {
        // Windows PowerShell puts a byte order mark in front of what it pipes to a program.
        let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text);
        // The parser's message could quote the token.
        let given: Given = serde_json::from_slice(text)
            .map_err(|_| refused("the input is not a sender and a recipient list"))?;
        if let Some(key) = &given.sender {
            key.check(now).map_err(|held| refused(held.reason()))?;
        }
        if let Some(snapshot) = &given.recipients {
            snapshot.check(now).map_err(|held| refused(held.reason()))?;
            let unnamed = |one: &Recipient| one.account.is_empty() || !one.room.starts_with('!');
            if snapshot.recipients.iter().any(unnamed) {
                return Err(refused("a recipient needs an account and a room"));
            }
        }
        Ok(Self {
            key: given.sender,
            recipients: given.recipients,
        })
    }

    /// Whether both are there, as a first setup needs.
    pub fn is_whole(&self) -> bool {
        self.key.is_some() && self.recipients.is_some()
    }

    /// Replace the files, the recipients first: a new key never meets an old list.
    ///
    /// # Errors
    /// A file cannot be written, or another key has the id of the one in use.
    pub fn store(&self, paths: &Paths) -> io::Result<()> {
        if let Some(key) = &self.key
            && let Ok(old) = read_private::<Key>(&paths.key)
            && old.id == key.id
            && old.access_token != key.access_token
        {
            // A refused key is known by its id, so the new one would never be used.
            return Err(refused("a new sender key needs an id of its own"));
        }
        if let Some(snapshot) = &self.recipients {
            write_private(&paths.recipients, &serde_json::to_vec(snapshot)?)?;
        }
        if let Some(key) = &self.key {
            write_private(&paths.key, &serde_json::to_vec(key)?)?;
        }
        Ok(())
    }
}

fn refused(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason.to_owned())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Recipient {
    /// The administrator's account id.
    account: String,
    /// Their direct room with the sender.
    room: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Journal {
    alerts: Vec<Alert>,
    refused_key: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Alert {
    kind: Kind,
    /// The ledger's episode; none when the ledger itself cannot be read.
    episode: Option<u64>,
    at: u64,
    deliveries: Vec<Delivery>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Delivery {
    account: String,
    attempts: u8,
    next_at: u64,
    state: Progress,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
enum Progress {
    Pending,
    Delivered,
    Failed,
}

impl Alert {
    fn finished(&self) -> bool {
        !self.deliveries.is_empty()
            && self
                .deliveries
                .iter()
                .all(|delivery| delivery.state != Progress::Pending)
    }
}

/// One alert for the status page. It names no account.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlertLine {
    pub kind: Kind,
    pub at: u64,
    pub attempts: u8,
    pub delivered: usize,
    pub finished: bool,
}

/// One message to one room. No `Debug`: it holds the access token.
pub struct Request {
    pub homeserver: SocketAddr,
    pub path: String,
    pub access_token: String,
    pub body: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub event_id: Option<String>,
    pub retry_after_s: u64,
}

pub trait Transport {
    /// Make one attempt, without retries or redirects.
    fn put(&mut self, request: &Request) -> io::Result<Reply>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pumped {
    /// The switch is off, or this is not the confirmed primary: no file was read.
    Off,
    /// Nothing is due.
    Quiet,
    Held(Held),
    Delivered,
    /// The attempt failed. The alert is tried again unless its attempts are spent.
    Failed,
}

pub struct Sender<T> {
    paths: Paths,
    transport: T,
    journal: Option<Journal>,
    /// The record in memory is not on disk: it is written before anything else is done.
    unsaved: bool,
    /// The lock that makes this sender the one that keeps the record, held for as long as it lives.
    owned: Option<OwnedLock>,
}

/// Closing the file is not enough: a child process started at that moment still has it open until
/// its exec, and the lock would outlive its sender.
struct OwnedLock(File);

impl Drop for OwnedLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl<T: Transport> Sender<T> {
    /// Reads nothing yet: a sender may exist while the switch is off.
    pub fn new(paths: Paths, transport: T) -> Self {
        Self {
            paths,
            transport,
            journal: None,
            unsaved: false,
            owned: None,
        }
    }

    /// Queue one alert. The same kind and episode again is the same alert, sent or not.
    ///
    /// # Errors
    /// The record of alerts cannot be used.
    pub fn queue(&mut self, kind: Kind, episode: Option<u64>, now: u64) -> Result<(), Held> {
        let journal = self.journal()?;
        if journal.alerts.iter().any(|alert| {
            alert.kind == kind
                && alert.episode == episode
                && (kind == Kind::Attention || !alert.finished())
        }) {
            return Ok(());
        }
        let before = journal.clone();
        if journal.alerts.len() >= ALERT_LIMIT {
            let oldest = journal.alerts.iter().position(Alert::finished);
            journal.alerts.remove(oldest.unwrap_or(0));
        }
        journal.alerts.push(Alert {
            kind,
            episode,
            at: now,
            deliveries: Vec::new(),
        });
        self.save_or_undo(before)
    }

    /// The incident is over: a later fault is news again, also one with the same episode, as
    /// when the ledger cannot be read.
    ///
    /// # Errors
    /// The record of alerts cannot be used.
    pub fn settle(&mut self) -> Result<(), Held> {
        let journal = self.journal()?;
        let before = journal.clone();
        journal
            .alerts
            .retain(|alert| alert.kind != Kind::Attention || !alert.finished());
        if journal.alerts.len() == before.alerts.len() {
            return Ok(());
        }
        self.save_or_undo(before)
    }

    /// Make at most one attempt, so that a slow homeserver cannot delay the next sample much.
    pub fn pump(&mut self, settings: Settings, role: Role, now: u64) -> Pumped {
        if !settings.primary_watchdog || role != Role::Primary {
            return Pumped::Off;
        }
        self.attempt(now).unwrap_or_else(Pumped::Held)
    }

    pub fn lines(&self) -> Vec<AlertLine> {
        let alerts = self.journal.iter().flat_map(|journal| &journal.alerts);
        alerts
            .map(|alert| AlertLine {
                kind: alert.kind,
                at: alert.at,
                attempts: alert
                    .deliveries
                    .iter()
                    .map(|delivery| delivery.attempts)
                    .max()
                    .unwrap_or(0),
                delivered: alert
                    .deliveries
                    .iter()
                    .filter(|delivery| delivery.state == Progress::Delivered)
                    .count(),
                finished: alert.finished(),
            })
            .collect()
    }

    fn attempt(&mut self, now: u64) -> Result<Pumped, Held> {
        if self.unsaved {
            self.save()?;
        }
        if self.journal()?.alerts.iter().all(Alert::finished) {
            return Ok(Pumped::Quiet);
        }
        let (key, homeserver, recipients) = self.permit(now)?;
        let Some((alert, position, recipient)) = self.due(&recipients, now)? else {
            return Ok(Pumped::Quiet);
        };
        let before = self.journal()?.clone();
        let request = {
            let alert = &mut self.journal()?.alerts[alert];
            let request = request(&key, homeserver, alert, recipient);
            let delivery = &mut alert.deliveries[position];
            delivery.attempts += 1;
            match RETRY_WAITS_S.get(usize::from(delivery.attempts) - 1) {
                Some(wait) => delivery.next_at = now.saturating_add(*wait),
                None => delivery.state = Progress::Failed,
            }
            request
        };
        // Spend the attempt before making it, so that a crash loop cannot repeat it without end.
        self.save_or_undo(before)?;
        let reply = self.transport.put(&request).unwrap_or_default();
        let journal = self.journal()?;
        let delivery = &mut journal.alerts[alert].deliveries[position];
        let result = match reply {
            Reply {
                status: 200,
                event_id: Some(_),
                ..
            } => {
                delivery.state = Progress::Delivered;
                Pumped::Delivered
            }
            Reply { status: 401, .. } => {
                // The key is at fault, not the alert: a new key starts with the same allowance.
                delivery.attempts -= 1;
                delivery.next_at = now;
                delivery.state = Progress::Pending;
                journal.refused_key = Some(key.id);
                Pumped::Held(Held::KeyRefused)
            }
            Reply { status: 403, .. } => {
                delivery.state = Progress::Failed;
                Pumped::Failed
            }
            Reply { retry_after_s, .. } => {
                let asked = now.saturating_add(retry_after_s.min(RETRY_AFTER_LIMIT_S));
                delivery.next_at = delivery.next_at.max(asked);
                Pumped::Failed
            }
        };
        self.save()?;
        Ok(result)
    }

    /// Everything that may forbid a send, read from the files as they are now.
    fn permit(&mut self, now: u64) -> Result<(Key, SocketAddr, Vec<Recipient>), Held> {
        airgap_off(&self.paths.configs)?;
        let key: Key = read_private(&self.paths.key).map_err(|_| Held::KeyUnavailable)?;
        let homeserver = key.check(now)?;
        if self.journal()?.refused_key.as_ref() == Some(&key.id) {
            return Err(Held::KeyRefused);
        }
        let snapshot: Snapshot =
            read_private(&self.paths.recipients).map_err(|_| Held::RecipientsUnavailable)?;
        snapshot.check(now)?;
        if snapshot.recipients.is_empty() {
            return Err(Held::NoRecipient);
        }
        Ok((key, homeserver, snapshot.recipients))
    }

    /// Give every unfinished alert one delivery for each recipient authorized now, and drop those
    /// still pending for anyone else. Returns the oldest one due: its alert, delivery and recipient.
    fn due<'a>(
        &mut self,
        recipients: &'a [Recipient],
        now: u64,
    ) -> Result<Option<(usize, usize, &'a Recipient)>, Held> {
        let alerts = &mut self.journal()?.alerts;
        for (index, alert) in alerts.iter_mut().enumerate() {
            if alert.finished() {
                continue;
            }
            alert.deliveries.retain(|delivery| {
                delivery.state != Progress::Pending
                    || recipients
                        .iter()
                        .any(|recipient| recipient.account == delivery.account)
            });
            for recipient in recipients {
                let deliveries = &mut alert.deliveries;
                if !deliveries
                    .iter()
                    .any(|delivery| delivery.account == recipient.account)
                {
                    deliveries.push(Delivery {
                        account: recipient.account.clone(),
                        attempts: 0,
                        next_at: 0,
                        state: Progress::Pending,
                    });
                }
            }
            for (position, delivery) in alert.deliveries.iter().enumerate() {
                // A time further off than any wait comes from a clock since set back.
                let turn = delivery.next_at <= now || delivery.next_at - now > RETRY_AFTER_LIMIT_S;
                if delivery.state == Progress::Pending
                    && turn
                    && let Some(recipient) = recipients
                        .iter()
                        .find(|recipient| recipient.account == delivery.account)
                {
                    return Ok(Some((index, position, recipient)));
                }
            }
        }
        Ok(None)
    }

    /// A second descriptor of the lock, as a child process has between its fork and its exec.
    #[cfg(test)]
    pub(crate) fn lock_copy(&self) -> Option<File> {
        self.owned.as_ref().and_then(|lock| lock.0.try_clone().ok())
    }

    /// The status port does not keep two watchdogs apart: one that came up while it was not the
    /// primary bound nothing. Two copies of the record would overwrite each other's answers.
    fn own(&mut self) -> Result<(), Held> {
        if self.owned.is_some() {
            return Ok(());
        }
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(false);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options
            .open(self.paths.journal.with_extension("lock"))
            .map_err(|_| Held::JournalUnavailable)?;
        file.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => Held::OtherSender,
            TryLockError::Error(_) => Held::JournalUnavailable,
        })?;
        self.owned = Some(OwnedLock(file));
        Ok(())
    }

    fn journal(&mut self) -> Result<&mut Journal, Held> {
        self.own()?;
        if self.journal.is_none() {
            self.journal = Some(match read_private(&self.paths.journal) {
                Ok(journal) => journal,
                Err(error) if error.kind() == io::ErrorKind::NotFound => Journal::default(),
                Err(_) => return Err(Held::JournalUnavailable),
            });
        }
        self.journal.as_mut().ok_or(Held::JournalUnavailable)
    }

    /// What could not be written stays in memory and is written later: the answer to an attempt,
    /// which may refuse the key or ask for a wait, happened whether or not it is on disk.
    fn save(&mut self) -> Result<(), Held> {
        let journal = self.journal()?;
        let bytes = serde_json::to_vec(journal).map_err(|_| Held::JournalUnavailable)?;
        let saved = write_private(&self.paths.journal, &bytes);
        self.unsaved = saved.is_err();
        saved.map_err(|_| Held::JournalUnavailable)
    }

    /// For a change that has to be on disk before it counts, such as an attempt about to be made:
    /// when it cannot be written it did not happen, and nothing is spent.
    fn save_or_undo(&mut self, before: Journal) -> Result<(), Held> {
        let saved = self.save();
        if saved.is_err() {
            self.journal = Some(before);
        }
        saved
    }
}

fn request(key: &Key, homeserver: SocketAddr, alert: &Alert, recipient: &Recipient) -> Request {
    // A retry repeats the transaction id, so the homeserver drops a duplicate of a message whose
    // answer was lost. The room is part of it: some homeservers compare ids across rooms.
    let transaction = format!(
        "ragon-watchdog-{}-{}-{}-{:08x}",
        alert.kind.name(),
        alert.episode.unwrap_or(0),
        alert.at,
        crc32fast::hash(recipient.room.as_bytes())
    );
    Request {
        homeserver,
        path: format!(
            "/_matrix/client/v3/rooms/{}/send/m.room.message/{transaction}",
            encode(&recipient.room)
        ),
        access_token: key.access_token.clone(),
        // m.text: Matrix clients do not notify for m.notice.
        body: serde_json::json!({ "msgtype": "m.text", "body": alert.kind.text() }).to_string(),
    }
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// The strictest level of the files and of the environment. A session's level file does not
/// apply: the watchdog belongs to no session.
fn airgap_off(paths: &[PathBuf]) -> Result<(), Held> {
    let files: Vec<(PathBuf, FileRead)> = paths
        .iter()
        .filter_map(|path| read_file(path).map(|text| (path.clone(), text)))
        .collect();
    if files.first().map(|(path, _)| path) != paths.first() || files.is_empty() {
        return Err(Held::PolicyUnreadable);
    }
    let environment = std::env::var(ragon_airgapped::ENV_VAR).ok();
    for environment in [None, environment.as_deref()] {
        let resolved = resolve_read(None, environment, &files);
        if !resolved.invalid.is_empty() {
            return Err(Held::PolicyUnreadable);
        }
        if resolved.level != Level::Off {
            return Err(Held::Airgapped);
        }
    }
    Ok(())
}

/// `http://` and a literal loopback address with a port: nothing to look up, and the key never
/// crosses a network.
fn loopback(homeserver: &str) -> Option<SocketAddr> {
    let address: SocketAddr = homeserver
        .strip_prefix("http://")?
        .trim_end_matches('/')
        .parse()
        .ok()?;
    address.ip().is_loopback().then_some(address)
}

/// Reads a file that only its owner can read. On Windows the protected folder's permissions apply.
/// A link is refused: what is checked is this path, and the link's target can have an access list.
pub(crate) fn read_private<D: DeserializeOwned>(path: &Path) -> io::Result<D> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        rustix::fs::OFlags::NOFOLLOW.bits() as i32,
    );
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    #[cfg(unix)]
    let private = crate::local::is_private(path, &metadata);
    #[cfg(not(unix))]
    let private = true;
    if !metadata.is_file() || !private || metadata.len() > FILE_LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT).read_to_end(&mut bytes)?;
    // The parser's message could quote the file.
    serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData.into())
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let next = path.with_extension("next");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&next)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&next, path)?;
    #[cfg(unix)]
    crate::ledger::sync_parent(path)?;
    Ok(())
}

/// One HTTP/1.1 exchange with the homeserver on this machine. It reads no proxy setting and
/// follows no redirect.
pub struct Loopback;

impl Transport for Loopback {
    fn put(&mut self, request: &Request) -> io::Result<Reply> {
        if !request.homeserver.ip().is_loopback() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let deadline = Instant::now() + SEND_DEADLINE;
        let mut stream = TcpStream::connect_timeout(&request.homeserver, SEND_DEADLINE)?;
        stream.set_write_timeout(Some(SEND_DEADLINE))?;
        stream.write_all(
            format!(
                "PUT {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                request.path,
                request.homeserver,
                request.access_token,
                request.body.len(),
                request.body
            )
            .as_bytes(),
        )?;
        let mut answer = Vec::new();
        let mut part = [0; 4096];
        while !complete(&answer) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || answer.len() as u64 > FILE_LIMIT {
                return Err(io::ErrorKind::TimedOut.into());
            }
            stream.set_read_timeout(Some(left))?;
            match stream.read(&mut part)? {
                0 => break,
                count => answer.extend_from_slice(&part[..count]),
            }
        }
        parse(&answer).ok_or_else(|| io::ErrorKind::InvalidData.into())
    }
}

fn split(answer: &[u8]) -> Option<(&str, &[u8])> {
    let end = answer.windows(4).position(|bytes| bytes == b"\r\n\r\n")?;
    Some((
        std::str::from_utf8(&answer[..end]).ok()?,
        &answer[end + 4..],
    ))
}

/// The announced length has arrived. Without one, the answer ends with the connection.
fn complete(answer: &[u8]) -> bool {
    let Some((head, body)) = split(answer) else {
        return false;
    };
    head.lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .is_some_and(|length| body.len() >= length)
}

fn parse(answer: &[u8]) -> Option<Reply> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Body {
        event_id: Option<String>,
        retry_after_ms: u64,
    }
    let (head, body) = split(answer)?;
    let status = head
        .strip_prefix("HTTP/1.")?
        .split(' ')
        .nth(1)?
        .parse()
        .ok()?;
    // The object alone, so that the size lines around a body sent as one chunk do not matter. A
    // body that is still not JSON acknowledges nothing, and the attempt is repeated.
    let object = body
        .iter()
        .position(|byte| *byte == b'{')
        .zip(body.iter().rposition(|byte| *byte == b'}'))
        .and_then(|(start, end)| body.get(start..=end))
        .unwrap_or_default();
    let body: Body = serde_json::from_slice(object).unwrap_or_default();
    Some(Reply {
        status,
        event_id: body.event_id,
        retry_after_s: body.retry_after_ms.div_ceil(1000),
    })
}
