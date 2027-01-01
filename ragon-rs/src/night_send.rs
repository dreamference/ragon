//! Night Shift's sender, for a client without ragon-admin, Windows, macOS or Linux
//! (specs/DREAMFERENCE_RAGON_NODE.md §13.3, §13.5; specs/DREAMFERENCE_WINDOWS_NODE.md G11): the
//! port of `NightShiftRemote.hand_off`, `submit`, `request_for`, `collect` and `_bring_back`, which
//! run inside `ragon-admin night run` where it is installed. A client without it has the launcher
//! do it:
//!
//! - `/night add --on <node>` hands the task over at once: the task's base commit is pushed to the
//!   node's job repository over the pairing, and `night-submit` asks the node to queue it.
//! - A task whose node did not answer stays `queued` with a note and is handed over again when
//!   `ragon` starts (a background thread, never waited for), on `/night list` and `/night show`
//!   when the repository has such a task, and with `/night send`.
//! - A task a node holds is `sent`. The same moments ask the node about it (`night-status`); a
//!   finished one has its branch `night/<id>` fetched, `night-fetched` sent, and its status, result
//!   and diff stat copied into this machine's queue. A `/night drop` of it is forwarded first
//!   (`night-cancel`). Nothing is merged: the branch arrives as a branch.
//!
//! Everything that leaves this machine goes through [`Transport`], so the flows are tested with a
//! fake. The real one runs `ssh` and `git` with the pairing's key and pinned host key
//! (`node_pairing::ssh_options`), as the Python sender does.

use std::collections::HashMap;
use std::collections::HashSet;
use std::io::Write as _;
use std::net::ToSocketAddrs as _;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use serde_json::Value;
use serde_json::json;
use sha1::Digest;
use sha1::Sha1;

use crate::night::read_task;
use crate::night::set_status;
use crate::night::text;
use crate::night::update_task;

/// A request longer than this goes on standard input (`night-submit -`); a node reads at most
/// `MAX_REQUEST_CHARS` there. Far below any argument limit, as in the Python sender.
pub const ARGUMENT_LIMIT: usize = 30_000;
/// ssh's own exit code when it could not talk to the node: the answer was lost, not refused.
pub const SSH_FAILED: i32 = 255;
/// The word in an older node's refusal of `night-submit -`: it decoded the `-` as the request.
pub const OLD_NODE_WORD: &str = "base64";
const OP_SUBMIT: &str = "night-submit";
const STDIN_ARGUMENT: &str = "-";
/// The statuses of a task another node holds.
const SENT: [&str; 2] = ["sent", "cancel-requested"];
/// The statuses a node's answer may finish a task with (`FINAL_STATUSES`).
const FINAL: [&str; 5] = ["done", "no-change", "stalled", "failed", "cancelled"];
/// How many hex digits of the digest a repository's name on the node carries, and its longest name.
const DIGEST_LEN: usize = 10;
const SLUG_MAX: usize = 80;
/// The shortest prefix of a node id that names it.
const MIN_PARTIAL_ID_LENGTH: usize = 4;
/// How long one `git push` or `git fetch` over the pairing may take.
const GIT_TIMEOUT: Duration = Duration::from_secs(300);
/// The longest one request to a node may take once connected (ssh's ConnectTimeout bounds only the
/// connect): a hung login must not hold the sender, which runs beside the session, for good.
const NODE_TIMEOUT: Duration = Duration::from_secs(120);

/// A paired node, as `~/.config/dreamference/nodes/<id>.json` records it. A record the Rust pairing
/// wrote has no address; one the Python pairing wrote may.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub node: String,
    pub name: String,
    pub user: String,
    pub ssh_port: u16,
    pub address: Option<String>,
    pub overlay_name: Option<String>,
    /// The person gave the address, so it belongs to the way to the node.
    pub address_fixed: bool,
}

impl Record {
    /// The record in a file's JSON, or None when it is not a node's.
    pub fn from_json(value: &Value) -> Option<Record> {
        let node = value["node"].as_str()?;
        let name = value["name"].as_str().filter(|name| !name.is_empty())?;
        if !crate::node_pairing::is_node_id(node) {
            return None;
        }
        let some = |key: &str| value[key].as_str().filter(|text| !text.is_empty()).map(str::to_string);
        Some(Record {
            node: node.to_string(),
            name: name.to_string(),
            user: some("user").unwrap_or_default(),
            ssh_port: value["ssh_port"].as_u64().and_then(|port| u16::try_from(port).ok()).filter(|port| *port != 0).unwrap_or(22),
            address: some("address"),
            overlay_name: some("overlay_name"),
            address_fixed: value["address_fixed"] == true,
        })
    }

    /// Whether `wanted` (lower case) names this node: its name, address, id or a long enough id prefix.
    /// An empty word names none.
    pub(crate) fn named(&self, wanted: &str) -> bool {
        let node = self.node.to_lowercase();
        !wanted.is_empty()
            && (wanted == self.name.to_lowercase()
                || wanted == self.address.as_deref().unwrap_or_default().to_lowercase()
                || wanted == node
                || (wanted.len() >= MIN_PARTIAL_ID_LENGTH && node.starts_with(wanted)))
    }
}

/// The `records` that `name` fits: two nodes may have one name. An id is one node's, whatever the
/// others are called.
pub(crate) fn fitting(records: impl Iterator<Item = Record>, name: &str) -> Vec<Record> {
    let wanted = name.trim().to_lowercase();
    let mut found: Vec<Record> = records.filter(|record| record.named(&wanted)).collect();
    if found.iter().any(|record| record.node.to_lowercase() == wanted) {
        found.retain(|record| record.node.to_lowercase() == wanted);
    }
    found
}

/// What a command run for the sender answered.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reply {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Reply {
    /// The answer of a command that could not be run: ssh's own "no answer".
    pub fn lost(why: &str) -> Reply {
        Reply { code: SSH_FAILED, stdout: String::new(), stderr: why.to_string() }
    }
}

/// Everything the sender does outside this process: finding the node, asking it, and git.
pub trait Transport {
    /// The paired node `name` names (name, address or id), if there is one; an error that names each
    /// of them when it fits several, for none of those may be taken.
    fn find(&self, name: &str) -> Result<Option<Record>, String>;
    /// Where the node answers now: a browse for its id, the remembered node, the record's address.
    fn address(&self, record: &Record) -> Option<String>;
    /// Sends one request to the node through the pairing's forced command, `input` on its standard input.
    fn node(&self, record: &Record, request: &str, input: Option<&str>) -> Reply;
    /// Runs git in `repo`. With a record, it reaches that node through the pairing (push, fetch).
    fn git(&self, repo: &Path, args: &[String], remote: Option<&Record>) -> Reply;
    /// This machine's node id (empty on a client without one) and its host name.
    fn identity(&self) -> (String, String);
    /// The `/airgapped` level the task would run at here, `off` or `on`.
    fn airgapped(&self, repo: &Path) -> String;
}

// -- pure pieces -------------------------------------------------------------------------------

/// A repository's name on the node: the folder name and a digest of this machine and the path, so
/// two checkouts of the same name do not share a job repository (`NodeJobSender.repo_slug`; the
/// shared vector `vectors/night-repo-slugs.json` holds both implementations to the same names).
pub fn repo_slug(sender_id: &str, real_path: &str) -> String {
    // A resolved path has no trailing separator (`os.path.realpath`), the root apart.
    let trimmed = real_path.trim_end_matches(|c| c == '/' || (cfg!(windows) && c == '\\'));
    let digest = Sha1::digest(format!("{sender_id}:{}", if trimmed.is_empty() { real_path } else { trimmed }).as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    let last = trimmed.rsplit(|c| c == '/' || (cfg!(windows) && c == '\\')).next().unwrap_or_default();
    let name: String = last.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '-' }).collect();
    // The node takes ASCII names that begin with a letter or a digit (`jobs::is_slug`).
    let name = name.trim_matches(|c| c == '.' || c == '-').trim_start_matches(['.', '_', '-']);
    // A run of dots is not accepted by the node's repository name check.
    let name = name.split('.').filter(|part| !part.is_empty()).collect::<Vec<_>>().join(".");
    let name = if name.is_empty() { "repo" } else { &name };
    format!("{name}-{}", &hex[..DIGEST_LEN]).chars().take(SLUG_MAX).collect()
}

/// The path of a repository as the slug digest takes it: resolved, with no verbatim prefix.
pub fn real_path(repo: &Path) -> String {
    crate::night::native_path(repo.to_path_buf()).to_string_lossy().into_owned()
}

/// The URL git pushes to and fetches from: the node's `serve-job` maps it to its job repository.
pub fn git_url(record: &Record, address: &str, slug: &str) -> String {
    let host = if address.contains(':') { format!("[{address}]") } else { address.to_string() };
    format!("ssh://{}@{host}:{}/jobs/{slug}.git", record.user, record.ssh_port)
}

/// `GIT_SSH_COMMAND` for the pairing's ssh options. Git for Windows runs it through `sh`: every
/// argument is single-quoted and a path is written with forward slashes (a backslash would be an
/// escape there). The port is in the URL, which git passes to ssh itself, so `-p <port>` is left out.
pub fn git_ssh_command(options: &[String]) -> String {
    let mut words = vec!["ssh".to_string()];
    let mut skip = false;
    for option in options {
        if skip {
            skip = false;
        } else if option == "-p" {
            skip = true;
        } else {
            words.push(format!("'{}'", option.replace('\\', "/").replace('\'', "'\\''")));
        }
    }
    words.join(" ")
}

/// The request the node is sent for one task (`NightShiftRemote.request_for`).
pub fn request_for(task: &Value, slug: &str, level: &str, author: (&str, &str), sender: (&str, &str)) -> Value {
    json!({
        "id": task["id"],
        "repo": slug,
        "base": task["base"],
        "task": task["task"],
        "test": task["test"],
        "airgapped": level,
        "author": {"name": author.0, "email": author.1},
        "sender": sender.0,
        "sender_name": sender.1,
    })
}

/// The request as `night-submit` takes it: JSON in URL-safe base64, padded.
pub fn payload(request: &Value) -> String {
    base64::engine::general_purpose::URL_SAFE.encode(request.to_string())
}

/// The last line of a node's answer that is a JSON object (`NightShiftRemote.json_line`).
pub fn json_line(text: &str) -> Option<Value> {
    let line = text.lines().rev().find(|line| line.starts_with('{'))?;
    serde_json::from_str::<Value>(line).ok().filter(Value::is_object)
}

/// The last `count` characters of a command's error output, without the space around it.
fn tail(text: &str, count: usize) -> String {
    let chars: Vec<char> = text.trim().chars().collect();
    chars[chars.len().saturating_sub(count)..].iter().collect()
}

/// Why a request was not sent at all, when the check of an older pairing held it back.
fn held_back(answer: &Reply) -> Option<String> {
    let why = answer.stderr.strip_prefix(crate::node_records::NOT_SENT)?;
    Some(format!("{}{}", crate::node_records::NOT_SENT, why.trim_end().trim_end_matches('.')))
}

/// A branch the node names in a result: `night/` and a plain name, nothing git would read as more.
fn plain_branch(branch: &str) -> bool {
    branch.strip_prefix("night/").is_some_and(|rest| {
        !rest.is_empty() && !rest.contains("..") && rest.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    })
}

// -- the queue's side --------------------------------------------------------------------------

/// Moves a task to `status` (a requested cancellation wins and becomes `cancelled`, as in
/// `NightShiftQueue.transition`), setting `fields`, only while its status is one of `from`: another
/// `ragon` that got there first is not written over. True when it was written.
fn transition(dir: &Path, id: &str, from: &[&str], status: &str, note: Option<&str>, fields: &[(&str, Value)]) -> bool {
    update_task(dir, id, |task| {
        let current = text(task, "status");
        if !from.contains(&current.as_str()) {
            return Ok(false);
        }
        for (key, value) in fields {
            task[*key] = value.clone();
        }
        let wanted = if current == "cancel-requested" && status != "cancelled" { "cancelled" } else { status };
        if current != wanted || note.is_some() {
            set_status(task, wanted, note);
        }
        Ok(true)
    })
    .unwrap_or(false)
}

/// Records why a task stays where it is, once: the same note is not written twice running.
fn note_task(dir: &Path, id: &str, note: &str) {
    let _ = update_task(dir, id, |task| {
        let last = task["history"].as_array().and_then(|history| history.last()).and_then(|entry| entry["note"].as_str()).map(str::to_string);
        if last.as_deref() != Some(note) {
            let current = text(task, "status");
            set_status(task, &current, Some(note));
        }
        Ok(())
    });
}

fn queued_for_a_node(task: &Value) -> bool {
    task["on"].as_str().is_some_and(|on| !on.is_empty()) && text(task, "status") == "queued"
}

fn held_by_a_node(task: &Value) -> bool {
    task["on"].as_str().is_some_and(|on| !on.is_empty()) && SENT.contains(&text(task, "status").as_str())
}

/// Whether the queue holds anything this sender has to look after, for `repo` or for every one.
pub fn has_work(dir: &Path, repo: Option<&Path>) -> bool {
    tasks(dir, repo).iter().any(|task| queued_for_a_node(task) || held_by_a_node(task))
}

fn tasks(dir: &Path, repo: Option<&Path>) -> Vec<Value> {
    match repo {
        Some(repo) => crate::night::tasks_for(dir, repo),
        None => {
            let mut all: Vec<Value> = std::fs::read_dir(dir.join("tasks"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
                .filter_map(|path| read_task(&path))
                .collect();
            all.sort_by_key(|task| text(task, "id"));
            all
        }
    }
}

// -- the flows ---------------------------------------------------------------------------------

/// Hands every queued task of `candidates` that names a node to it. Lines say what happened.
pub fn hand_off(dir: &Path, transport: &dyn Transport, candidates: &[Value]) -> Vec<String> {
    let mut lines = Vec::new();
    for task in candidates.iter().filter(|task| queued_for_a_node(task)) {
        let id = text(task, "id");
        let on = text(task, "on");
        let found = match transport.find(&on) {
            Ok(found) => found,
            Err(several) => {
                let why = format!("{several} The task stays queued.");
                note_task(dir, &id, &why);
                lines.push(format!("{id}: {why}"));
                continue;
            }
        };
        let Some(record) = found else {
            let message = format!("{on} is not a paired node: pair once with `ragon node pair <user@host> [port]`, then queue the task again.");
            let fields = [("result", json!({"last_message": message}))];
            if transition(dir, &id, &["queued"], "failed", Some(&format!("{on} is not a paired node")), &fields) {
                lines.push(format!("{id}: {message}"));
            }
            continue;
        };
        let repo = PathBuf::from(text(task, "repo"));
        let (sender_id, sender_name) = transport.identity();
        let slug = repo_slug(&sender_id, &real_path(&repo));
        let stays = |lines: &mut Vec<String>, why: String| {
            note_task(dir, &id, &why);
            lines.push(format!("{id}: {why}"));
        };
        let Some(address) = transport.address(&record) else {
            stays(&mut lines, format!("{} is not on the network; the task stays queued for it.", record.name));
            continue;
        };
        let pushed = transport.git(
            &repo,
            &["push".into(), "--quiet".into(), git_url(&record, &address, &slug), format!("{}:refs/night/{id}", text(task, "base"))],
            Some(&record),
        );
        if pushed.code != 0 {
            let why = held_back(&pushed).unwrap_or_else(|| {
                if pushed.stderr.contains("shallow update not allowed") {
                    format!("{} cannot take the history of a shallow clone (run `git fetch --unshallow` in this repository)", record.name)
                } else {
                    format!("could not reach {} ({})", record.name, tail(&pushed.stderr, 200))
                }
            });
            stays(&mut lines, format!("{why}; the task stays queued for it."));
            continue;
        }
        let config = |key: &str| {
            let answer = transport.git(&repo, &["config".into(), key.into()], None);
            if answer.code == 0 { answer.stdout.trim().to_string() } else { String::new() }
        };
        let request = request_for(task, &slug, &transport.airgapped(&repo), (&config("user.name"), &config("user.email")), (&sender_id, &sender_name));
        let answer = submit(transport, &record, &payload(&request));
        let reply = json_line(&answer.stdout).unwrap_or_else(|| json!({}));
        if answer.code == SSH_FAILED {
            let why = held_back(&answer).unwrap_or_else(|| format!("{} did not answer", record.name));
            stays(&mut lines, format!("{why}; the task stays queued for it."));
            continue;
        }
        if answer.code != 0 {
            let reason = reply["error"].as_str().map(str::to_string).filter(|text| !text.is_empty()).unwrap_or_else(|| {
                let tail = tail(&answer.stderr, 300);
                if tail.is_empty() { "refused".to_string() } else { tail }
            });
            let message = format!("{} refused the task: {reason}", record.name);
            let fields = [("result", json!({"last_message": message, "node": record.name}))];
            if transition(dir, &id, &["queued"], "failed", Some(&format!("{} refused it", record.name)), &fields) {
                lines.push(format!("{id}: {message}"));
            }
            continue;
        }
        let fields = [("sent_to", json!({"node": record.node, "name": record.name, "slug": slug}))];
        if transition(dir, &id, &["queued"], "sent", Some(&format!("handed to {}", record.name)), &fields) {
            lines.push(format!("{id}: handed to {}.", record.name));
            if let Some(note) = reply["note"].as_str().filter(|note| !note.is_empty()) {
                lines.push(format!("{id} on {}: {note}", record.name));
            }
        } else if transition(dir, &id, &["cancelled"], "cancel-requested", None, &fields) {
            // Dropped while it was being handed over: the node has it. Held as sent to that node
            // until it answers that it stopped, so a cancel that fails now is asked again.
            transport.node(&record, &format!("night-cancel {id}"), None);
            lines.push(format!("{id}: dropped during the hand-off; {} was told to stop it.", record.name));
        }
    }
    lines
}

/// One `night-submit`: the request as its argument while that is short, else on standard input. A
/// node older than that reads only the argument and refuses `-` as bad base64; it is then sent the
/// argument, as before.
pub fn submit(transport: &dyn Transport, record: &Record, payload: &str) -> Reply {
    if OP_SUBMIT.len() + 1 + payload.len() <= ARGUMENT_LIMIT {
        return transport.node(record, &format!("{OP_SUBMIT} {payload}"), None);
    }
    let answer = transport.node(record, &format!("{OP_SUBMIT} {STDIN_ARGUMENT}"), Some(payload));
    let error = json_line(&answer.stdout).map(|reply| reply["error"].to_string()).unwrap_or_default();
    if answer.code != 0 && answer.code != SSH_FAILED && error.contains(OLD_NODE_WORD) {
        return transport.node(record, &format!("{OP_SUBMIT} {payload}"), None);
    }
    answer
}

/// Asks each node about the tasks of `candidates` it holds, forwards a `/night drop`, and brings
/// back what finished.
pub fn collect(dir: &Path, transport: &dyn Transport, candidates: &[Value]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut silent: HashSet<String> = HashSet::new();
    for listed in candidates.iter().filter(|task| held_by_a_node(task)) {
        let id = text(listed, "id");
        // The queue may have moved on since the list was read (another `ragon`, a drop).
        let Some(task) = read_task(&dir.join("tasks").join(format!("{id}.json"))).filter(held_by_a_node) else { continue };
        let target = &task["sent_to"];
        let wanted = target["node"].as_str().map(str::to_string).unwrap_or_else(|| text(&task, "on"));
        let found = transport.find(&wanted).and_then(|found| {
            let name = || target["name"].as_str().map(str::to_string).unwrap_or_else(|| text(&task, "on"));
            found.ok_or_else(|| format!("{} is no longer paired, so its result cannot be fetched.", name()))
        });
        let record = match found {
            Ok(record) => record,
            Err(why) => {
                note_task(dir, &id, &why);
                lines.push(format!("{id}: {why}"));
                continue;
            }
        };
        if silent.contains(&record.node) {
            continue;
        }
        if text(&task, "status") == "cancel-requested" {
            transport.node(&record, &format!("night-cancel {id}"), None);
        }
        let answer = transport.node(&record, &format!("night-status {id}"), None);
        let status = json_line(&answer.stdout);
        let missing = crate::night_node::NO_SUCH_TASK;
        if answer.code == 1 && status.as_ref().and_then(|value| value["error"].as_str()) == Some(missing) {
            let why = format!("{} no longer has this task", record.name);
            if transition(dir, &id, &SENT, "failed", Some(&why), &[]) {
                lines.push(format!("{id}: {why}."));
            }
            continue;
        }
        let Some(status) = status.filter(|_| answer.code == 0) else {
            silent.insert(record.node.clone());
            let why = held_back(&answer).unwrap_or_else(|| format!("{} did not answer about its tasks", record.name));
            let why = format!("{why}; they stay sent.");
            note_task(dir, &id, &why);
            lines.push(why);
            continue;
        };
        if status["status"].as_str().is_some_and(|status| FINAL.contains(&status)) {
            lines.extend(bring_back(dir, transport, &task, &record, &status));
        }
    }
    lines
}

/// Fetches a finished task's branch and copies its result into this machine's record.
fn bring_back(dir: &Path, transport: &dyn Transport, task: &Value, record: &Record, status: &Value) -> Vec<String> {
    let id = text(task, "id");
    let repo = PathBuf::from(text(task, "repo"));
    let mut result = status["result"].as_object().cloned().unwrap_or_default();
    result.insert("node".into(), json!(record.name));
    let branch = result.get("branch").and_then(Value::as_str).map(str::to_string).filter(|branch| !branch.is_empty());
    if let Some(branch) = branch {
        let slug = task["sent_to"]["slug"].as_str().map(str::to_string).unwrap_or_else(|| repo_slug(&transport.identity().0, &real_path(&repo)));
        let fetched = match (plain_branch(&branch), transport.address(record)) {
            (false, _) => Reply { code: 1, stderr: format!("{branch:?} is not a branch Night Shift names"), ..Reply::default() },
            (true, None) => Reply::lost("the node is not on the network"),
            (true, Some(address)) => transport.git(
                &repo,
                &["fetch".into(), "--quiet".into(), git_url(record, &address, &slug), format!("+refs/heads/{branch}:refs/heads/{branch}")],
                Some(record),
            ),
        };
        if fetched.code != 0 {
            result.remove("branch");
            let tail = tail(&fetched.stderr, 200);
            result.insert(
                "last_message".into(),
                json!(format!("the task finished on {}, but its branch could not be fetched: {tail}", record.name)),
            );
            transition(dir, &id, &SENT, "sent", Some("fetch failed"), &[("result", Value::Object(result))]);
            return vec![format!("{id}: finished on {}, but its branch could not be fetched; it stays sent.", record.name)];
        }
        let range = format!("{}..{branch}", text(task, "base"));
        let stat = transport.git(&repo, &["diff".into(), "--stat".into(), range], None);
        let stat = stat.stdout.trim_end().to_string();
        if stat.chars().any(|c| !c.is_whitespace()) {
            result.insert("diff_stat".into(), json!(stat));
        }
    }
    let final_status = text(status, "status");
    let note = format!("came back from {}", record.name);
    // The queue first: a `ragon` that ends between the two steps leaves the node asked once too
    // often, never the result unrecorded.
    if transition(dir, &id, &SENT, &final_status, Some(&note), &[("result", Value::Object(result))]) {
        transport.node(record, &format!("night-fetched {id}"), None);
        return vec![format!("{id}: {final_status}, came back from {}.", record.name)];
    }
    Vec::new()
}

/// Hands over what is queued for a node and collects what is held, for `repo` or for every one.
pub fn send_all(dir: &Path, transport: &dyn Transport, repo: Option<&Path>) -> Vec<String> {
    let mut lines = hand_off(dir, transport, &tasks(dir, repo));
    lines.extend(collect(dir, transport, &tasks(dir, repo)));
    lines
}

// -- the real transport ------------------------------------------------------------------------

/// `ssh` and `git` as the Python sender runs them.
pub struct Real {
    addresses: Mutex<HashMap<String, Option<String>>>,
}

impl Real {
    pub fn new() -> Real {
        Real { addresses: Mutex::new(HashMap::new()) }
    }

    /// The records in `~/.config/dreamference/nodes/*.json`, by name.
    fn records() -> Vec<Record> {
        let Some(dir) = crate::node_pairing::home().map(|home| crate::node_pairing::nodes_dir(&home)) else { return Vec::new() };
        let mut records: Vec<Record> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .filter_map(|path| serde_json::from_str::<Value>(&std::fs::read_to_string(path).ok()?).ok())
            .filter(crate::node_records::is_paired)
            .filter_map(|value| Record::from_json(&value))
            .collect();
        records.sort_by(|a, b| a.name.cmp(&b.name));
        records
    }

    fn ssh_options(record: &Record) -> Option<Vec<String>> {
        let home = crate::node_pairing::home()?;
        let known = crate::node_pairing::nodes_dir(&home).join("known_hosts");
        Some(crate::node_pairing::ssh_options(&crate::node_pairing::key_path(&home), &known, &record.node, record.ssh_port))
    }

    /// The way a record names to its node: an address that was found for another way is not used again.
    fn way(record: &Record) -> String {
        let fixed = record.address.as_deref().filter(|_| record.address_fixed);
        format!("{} {fixed:?} {:?}", record.node, record.overlay_name)
    }

    /// Whether the node at `address` may be sent anything (`check_old_pairing`); the lost request if not.
    fn check(record: &Record, address: &str) -> Result<(), Reply> {
        let home = crate::node_pairing::home().ok_or_else(|| Reply::lost("no home folder"))?;
        let chosen = json!({
            "user": record.user, "ssh_port": record.ssh_port, "overlay_name": record.overlay_name,
            "address": record.address, "address_fixed": record.address_fixed,
        });
        let chosen = chosen.as_object().cloned().unwrap_or_default();
        crate::node_records::check_old_pairing(&home, &record.node, &chosen, address).map_err(|why| Reply::lost(&why))
    }

    pub(crate) fn resolve(record: &Record) -> Option<String> {
        use crate::node::Browser as _;
        let wanted = ragon_node_locator::Node { node: record.node.clone(), name: record.name.clone(), ..Default::default() };
        let advertised = crate::node::MdnsBrowser
            .browse(Some(&wanted))
            .into_iter()
            .find(|advert| advert.node.node == record.node)
            .map(|advert| advert.node.address)
            .filter(|address| !address.is_empty());
        advertised
            .or_else(|| ragon_node_locator::remembered().filter(|node| node.node == record.node).map(|node| node.address).filter(|address| !address.is_empty()))
            .or_else(|| record.address.clone())
            .or_else(|| record.overlay_name.clone())
            .or_else(|| {
                let resolves = |host: &str| (host, 22).to_socket_addrs().is_ok();
                Some(last_resort_host(&record.name, cfg!(windows), resolves))
            })
    }
}

/// The node's own name as the last address to try. Windows resolves a bare host name on the LAN
/// (LLMNR); macOS and Linux often resolve only `<name>.local`, so a node whose advertisement the
/// browse did not see is still reached there.
fn last_resort_host(name: &str, windows: bool, resolves: impl Fn(&str) -> bool) -> String {
    if windows || name.contains('.') || name.is_empty() || resolves(name) {
        return name.to_string();
    }
    format!("{name}.local")
}

impl Default for Real {
    fn default() -> Self {
        Real::new()
    }
}

pub(crate) fn reply_of(output: std::io::Result<std::process::Output>) -> Reply {
    match output {
        Ok(output) => Reply {
            code: output.status.code().unwrap_or(SSH_FAILED),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        },
        Err(error) => Reply::lost(&error.to_string()),
    }
}

impl Transport for Real {
    fn find(&self, name: &str) -> Result<Option<Record>, String> {
        let mut found = fitting(Real::records().into_iter(), name);
        if found.len() > 1 {
            let nodes: Vec<String> = found.iter().map(|record| format!("{} ({})", record.name, record.node)).collect();
            return Err(format!("{name} fits {} nodes, name one by its id: {}.", nodes.len(), nodes.join(", ")));
        }
        Ok(found.pop())
    }

    fn address(&self, record: &Record) -> Option<String> {
        let mut known = self.addresses.lock().ok()?;
        known.entry(Real::way(record)).or_insert_with(|| Real::resolve(record)).clone()
    }

    fn node(&self, record: &Record, request: &str, input: Option<&str>) -> Reply {
        let (Some(address), Some(options)) = (self.address(record), Real::ssh_options(record)) else {
            return Reply::lost(&format!("{} is not on the network", record.name));
        };
        if let Err(lost) = Real::check(record, &address) {
            return lost;
        }
        let mut command = ragon_safegit::programs::start("ssh");
        command.args(options);
        if input.is_none() {
            // Without -n, Windows' ssh waits for end of input on a null stdin after the node has answered.
            command.arg("-n");
        }
        command
            .arg(format!("{}@{address}", record.user))
            .arg(request)
            .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => return Reply::lost(&error.to_string()),
        };
        // Written from a thread: a request longer than the pipe's buffer must not wait for ssh to read it.
        let writer = input.and_then(|text| {
            let mut stdin = child.stdin.take()?;
            let bytes = text.as_bytes().to_vec();
            Some(std::thread::spawn(move || {
                let _ = stdin.write_all(&bytes);
            }))
        });
        let output = wait_bounded(child, NODE_TIMEOUT);
        if let Some(writer) = writer {
            let _ = writer.join();
        }
        reply_of(output)
    }

    fn git(&self, repo: &Path, args: &[String], remote: Option<&Record>) -> Reply {
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        let mut command = match ragon_safegit::command(repo, &words) {
            Ok(command) => command,
            Err(error) => return reply_of(Err(error)),
        };
        if let Some(record) = remote {
            let (Some(address), Some(options)) = (self.address(record), Real::ssh_options(record)) else {
                return Reply::lost(&format!("{} is not on the network", record.name));
            };
            if let Err(lost) = Real::check(record, &address) {
                return lost;
            }
            command.env("GIT_SSH_COMMAND", git_ssh_command(&options)).env("GIT_TERMINAL_PROMPT", "0");
        }
        reply_of(ragon_safegit::run(command, GIT_TIMEOUT))
    }

    fn identity(&self) -> (String, String) {
        let id = ragon_node_locator::node_id_file()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| text.trim().to_string())
            .unwrap_or_default();
        (id, ragon_supervisor::host::host_name().unwrap_or_default())
    }

    fn airgapped(&self, repo: &Path) -> String {
        ragon_airgapped::resolve_in(&[], std::env::var(ragon_airgapped::ENV_VAR).ok(), repo).level.name().to_string()
    }
}

/// `child`'s output, its stdout and stderr read while it runs; killed after `timeout`.
pub(crate) fn wait_bounded(
    child: impl Into<ragon_safegit::programs::Started>,
    timeout: Duration,
) -> std::io::Result<std::process::Output> {
    let mut child = child.into();
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>));
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, format!("no answer within {}s", timeout.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok(std::process::Output { status, stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

// -- what the launcher calls -------------------------------------------------------------------

/// Whether this machine's launcher is the sender: a client without ragon-admin (Windows, macOS,
/// Linux). A node, or a machine with ragon-admin, has `ragon-admin night run` (the Python sender).
pub fn is_sender(runner_present: bool) -> bool {
    !runner_present
}

/// `/night send`: hands over what is queued for a node and collects what is held.
pub fn command_send(dir: &Path, repo: &Path, runner_present: bool) -> Vec<String> {
    if !is_sender(runner_present) {
        return vec![
            "Nothing to send from here: a node works its own queue, and `ragon-admin night run` hands tasks over and collects them \
             on a Linux or macOS client."
                .to_string(),
        ];
    }
    let mut lines = send_all(dir, &Real::new(), Some(repo));
    if lines.is_empty() {
        lines.push("Nothing is waiting for a node, and no node holds a task of this repository that has finished.".to_string());
    }
    lines
}

/// What `/night add --on` prints after the task is queued: it is handed over at once.
pub fn after_add(dir: &Path, repo: &Path, id: &str) -> Vec<String> {
    let task = crate::night::tasks_for(dir, repo).into_iter().filter(|task| text(task, "id") == id).collect::<Vec<_>>();
    let mut lines = hand_off(dir, &Real::new(), &task);
    if crate::night::tasks_for(dir, repo).iter().any(|task| text(task, "id") == id && text(task, "status") == "queued") {
        lines.push("It is handed over again when `ragon` starts, on /night list and /night show, or with /night send.".to_string());
    }
    lines
}

/// Before `/night list` and `/night show`: asks about what the repository has with a node.
pub fn refresh(dir: &Path, repo: &Path) -> Vec<String> {
    if !has_work(dir, Some(repo)) {
        return Vec::new();
    }
    send_all(dir, &Real::new(), Some(repo))
}

/// When `ragon` starts: the same for every repository, in a thread nobody waits for.
pub fn in_background(dir: PathBuf) {
    if !has_work(&dir, None) {
        return;
    }
    let _ = std::thread::Builder::new().name("night-send".into()).spawn(move || {
        send_all(&dir, &Real::new(), None);
    });
}

#[cfg(test)]
#[path = "night_send_tests.rs"]
pub(crate) mod tests;
