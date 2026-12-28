//! What a Mac's node answers its paired nodes about its stage of an advisor on three Macs (tracker
//! #2961): the four requests of `dreamference/node/node_advisor_serve.py`, with the same answers.
//! Both run the `chain` of `ragon-rs/vectors/advisor/node-requests.json`.
//!
//! sshd starts the forced command as the account that let the key in, and the setup runs as that same
//! account. So the answer comes from what the setup keeps in that account's home, and no other file is
//! written for it: the record, the keys of the other two Macs, the pid file and the model. Every answer
//! is of now: the process is looked up and the program is hashed again for each request.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::Digest as _;

use crate::advisor_answers::{NOT_READY, is_request, probe, public_key, read, text, written};
use crate::advisor_stage::{FRONT_PORT, LINK_PEERS, LINK_PORT};
use crate::json::{self, Value};

/// The setup's folder in the home of its account (`STATE_REL` in link_authorization.py).
pub const ROOT: &str = ".local/share/dreamference/advisor";
/// This account's pairing key (`KEY_NAME` in node_pairing.py).
pub const PAIRING_KEY: &str = ".ssh/ragon-node_ed25519.pub";
pub const PROGRAM: &str = "ragon-mac-stage";
const RECORD: &str = "state.json";
const PID: &str = "engine.pid";
const MODEL: &str = "model";
const WEIGHTS: &str = "safetensors";
/// Above the front's own 2 s question to each other stage.
const FRONT_WITHIN: Duration = Duration::from_secs(3);
const MAX_ANSWER: u64 = 64 * 1024;
const TAG_LENGTH: usize = 16;

/// What the system says of a process.
pub trait Processes {
    /// When it started, as the pid file has it; None when it is gone.
    fn started(&self, pid: u32) -> Option<String>;
    /// Whether it listens on the local port itself, or holds a connection there.
    fn serves(&self, pid: u32, port: u16) -> bool;
}

/// `ps` and `lsof`, as `MacProcesses` in mac_processes.py asks them; a tool that fails says nothing.
pub struct System;

impl System {
    /// The text of a start follows the caller's language and time zone, so both are fixed here and in
    /// `_start_identity` of process_engine.py, which writes the pid file.
    fn said(program: &str, arguments: &[&str]) -> String {
        let done = std::process::Command::new(program).args(arguments).env("LC_ALL", "C").env("TZ", "UTC0").output();
        done.map(|done| String::from_utf8_lossy(&done.stdout).into_owned()).unwrap_or_default()
    }
}

impl Processes for System {
    fn started(&self, pid: u32) -> Option<String> {
        let said = Self::said("/bin/ps", &["-o", "lstart=", "-p", &pid.to_string()]);
        Some(said.trim().to_string()).filter(|started| !started.is_empty())
    }

    fn serves(&self, pid: u32, port: u16) -> bool {
        let (pid, port_only) = (pid.to_string(), format!("-iTCP:{port}"));
        socket_serves(&Self::said("/usr/sbin/lsof", &["-nP", "-a", "-p", &pid, &port_only, "-FnT"]), port)
    }
}

/// Whether `lsof -FnT` names a socket of the local `port` that listens or is connected.
pub fn socket_serves(said: &str, port: u16) -> bool {
    let (mut here, end) = (false, format!(":{port}"));
    said.lines().any(|line| {
        if let Some(name) = line.strip_prefix('n') {
            here = name.split("->").next().is_some_and(|local| local.ends_with(&end));
        }
        here && matches!(line, "TST=LISTEN" | "TST=ESTABLISHED")
    })
}

/// One Mac: where its setup's files are, and how its processes are asked about.
pub struct Mac<'a> {
    pub root: PathBuf,
    pub pairing_key: PathBuf,
    pub program: PathBuf,
    pub link_port: u16,
    pub front_port: u16,
    pub processes: &'a dyn Processes,
}

struct Stage {
    number: u64,
    line: String,
}

impl Mac<'_> {
    /// The Mac whose account has this `home`; `engine` is the folder of the installed engine.
    pub fn of(home: &Path, engine: &Path) -> Mac<'static> {
        Mac {
            root: home.join(ROOT),
            pairing_key: home.join(PAIRING_KEY),
            program: engine.join("bin").join(PROGRAM),
            link_port: LINK_PORT,
            front_port: FRONT_PORT,
            processes: &System,
        }
    }

    /// Answers `words` for the node whose key has `tag`; None when they are none of the four requests.
    ///
    /// Any paired node gets the probe and the key, before a setup here too: the setup on another Mac asks
    /// for them first. The status and the record are for the other two Macs of this setup alone.
    pub fn serve(&self, words: &[String], tag: &str, out: &mut dyn Write, err: &mut dyn Write) -> Option<i32> {
        if !is_request(words) {
            return None;
        }
        let stage = || self.members().iter().any(|member| member == tag).then(|| self.stage()).flatten();
        let answer = match words[0].as_str() {
            "advisor-probe" => return Some(probe(&words[1], out, err)),
            "advisor-key" => return Some(public_key(&std::fs::read_to_string(&self.pairing_key).unwrap_or_default(), out, err)),
            // Only stage 0 says it, or two Macs could ask each other for ever.
            "advisor-status" => stage().filter(|stage| stage.number == 0 && self.front_ready() && self.pid().is_some()).map(|_| "ready".to_string()),
            _ => stage().map(|stage| stage.line),
        };
        Some(written(writeln!(out, "{}", answer.as_deref().unwrap_or(NOT_READY))))
    }

    /// The tags of the keys that the setup was made with.
    fn members(&self) -> Vec<String> {
        let kept = std::fs::read_to_string(self.root.join(LINK_PEERS)).unwrap_or_default();
        let record = read(&self.root.join(RECORD));
        let machines = record.as_ref().and_then(|record| record.get("machines")).and_then(Value::as_array);
        let named = machines.into_iter().flatten().map(|machine| text(machine, "key"));
        kept.lines().chain(named).filter_map(tag_of).collect()
    }

    /// The stage that is set up here, while its process serves it and all of it is as it was set up.
    fn stage(&self) -> Option<Stage> {
        let record = read(&self.root.join(RECORD))?;
        let number = record.get("half")?.as_u64()?;
        let [build, manifest, split] = ["build", "manifest", "split"].map(|name| text(&record, name));
        let stages = split.split('/').count() as u64;
        let machines = record.get("machines")?.as_array()?.len() as u64;
        let whole = matches!(record.get("installed"), Some(Value::Bool(true)))
            && stages > 1
            && machines == stages
            && number < stages
            && !build.is_empty()
            && !manifest.is_empty()
            && self.holds(record.get("files")?)
            && self.hash().as_deref() == Some(build);
        let port = if number == 0 { self.front_port } else { self.link_port };
        if !whole || !self.processes.serves(self.pid()?, port) {
            return None;
        }
        Some(Stage { number, line: crate::advisor_answers::record_line(number, build, manifest, split) })
    }

    /// The process that the setup started, while it is that very one: a number is used again.
    fn pid(&self) -> Option<u32> {
        let kept = std::fs::read_to_string(self.root.join(PID)).ok()?;
        let (pid, started) = kept.trim().split_once(' ')?;
        let pid = pid.parse().ok()?;
        (self.processes.started(pid)?.as_str() == started).then_some(pid)
    }

    /// Whether every file of the model is here with its size, and no other weights: the engine counts
    /// each weight file of the folder into the model's identity.
    fn holds(&self, files: &Value) -> bool {
        let Value::Object(files) = files else { return false };
        let folder = self.root.join(MODEL);
        let size = |name: &str| std::fs::metadata(folder.join(name)).ok().map(|found| found.len());
        let Ok(entries) = std::fs::read_dir(&folder) else { return false };
        let foreign = entries.flatten().any(|entry| {
            let path = PathBuf::from(entry.file_name());
            path.extension().is_some_and(|kind| kind == WEIGHTS) && !files.iter().any(|(name, _)| Path::new(name) == path)
        });
        !files.is_empty() && !foreign && files.iter().all(|(name, bytes)| bytes.as_u64().is_some_and(|bytes| size(name) == Some(bytes)))
    }

    /// The hash of the program that a start would run now, as `InstalledStage.build` in Python has it.
    fn hash(&self) -> Option<String> {
        if !startable(&self.program) {
            return None;
        }
        let (mut program, mut hash) = (std::fs::File::open(&self.program).ok()?, sha2::Sha256::new());
        std::io::copy(&mut program, &mut hash).ok()?;
        Some(format!("{:x}", hash.finalize()))
    }

    /// Whether the front of stage 0 says that all three stages answer.
    fn front_ready(&self) -> bool {
        let models = self.front_models().and_then(|body| json::parse(&body).ok());
        let first = models.as_ref().and_then(|models| models.get("data")).and_then(Value::as_array).and_then(|rows| rows.first());
        first.is_some_and(|model| text(model, "state") == "ready")
    }

    fn front_models(&self) -> Option<String> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, self.front_port));
        let mut front = TcpStream::connect_timeout(&address, FRONT_WITHIN).ok()?;
        front.set_read_timeout(Some(FRONT_WITHIN)).ok()?;
        front.set_write_timeout(Some(FRONT_WITHIN)).ok()?;
        write!(front, "GET /v1/models HTTP/1.0\r\nHost: {address}\r\nConnection: close\r\n\r\n").ok()?;
        let mut answer = String::new();
        front.take(MAX_ANSWER).read_to_string(&mut answer).ok()?;
        let (head, body) = answer.split_once("\r\n\r\n")?;
        (head.split_whitespace().nth(1) == Some("200")).then(|| body.to_string())
    }
}

/// Whether this account may start `program`, as `shutil.which` asks in Python. The execute bits alone do
/// not say it: the owner of a file with mode 0641 may not start it, though others may.
#[cfg(unix)]
fn startable(program: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    unsafe extern "C" {
        fn access(path: *const std::ffi::c_char, mode: i32) -> i32;
    }
    const X_OK: i32 = 1;
    let Ok(path) = std::ffi::CString::new(program.as_os_str().as_bytes()) else { return false };
    // SAFETY: a string that ends in a zero byte and outlives the call.
    program.is_file() && unsafe { access(path.as_ptr(), X_OK) } == 0
}

#[cfg(not(unix))]
fn startable(program: &Path) -> bool {
    program.is_file()
}

/// `NodeServe.key_tag` of a public key's line: what the forced command of that key names.
fn tag_of(line: &str) -> Option<String> {
    let body = line.split_whitespace().nth(1)?;
    Some(format!("{:x}", sha2::Sha256::digest(body))[..TAG_LENGTH].to_string())
}
