//! Network backup reads (§11.2). The round owns a common deadline. A killed child can
//! remain in uninterruptible kernel sleep, so it keeps its mount slot until reaped.

use crate::backup::{Source, item_name, probe_source};
use crate::host::{Host, RealHost};
use crate::{Item, State, Weight};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub const DEADLINE: Duration = Duration::from_secs(20);
const MAX_CHILDREN: usize = 4;
const MAX_REPLY_BYTES: usize = 1 << 20;
const POLL_INTERVAL: Duration = Duration::from_millis(10);
pub const COMMAND: &str = "__backup-probe";

/// One child, possibly still in the kernel after receiving a kill signal.
pub trait ProbeChild {
    /// Returns a reply only after the child has exited successfully and been reaped.
    fn try_result(&mut self) -> io::Result<Option<Vec<Item>>>;
    /// Requests termination without waiting.
    fn kill(&mut self);
    /// Checks and reaps without waiting. May be called repeatedly.
    fn try_reap(&mut self) -> bool;
}

struct Process {
    child: Child,
    output: UnixStream,
    reply: Vec<u8>,
}

impl ProbeChild for Process {
    fn try_result(&mut self) -> io::Result<Option<Vec<Item>>> {
        let status = self.child.try_wait()?;
        // Drain while the child runs so a large reply cannot fill the pipe and block exit.
        let remaining = MAX_REPLY_BYTES + 1 - self.reply.len();
        match (&mut self.output)
            .take(remaining as u64)
            .read_to_end(&mut self.reply)
        {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        if self.reply.len() > MAX_REPLY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "mount reply too large",
            ));
        }
        match status {
            Some(status) if status.success() => Ok(Some(serde_json::from_slice(&self.reply)?)),
            Some(_) => Err(io::Error::other("mount probe exited unsuccessfully")),
            None => Ok(None),
        }
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        self.reply = Vec::new();
    }

    fn try_reap(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }
}

/// Re-executes the monitor with only the sources on this mount, with no shell.
pub(crate) fn spawn(host: &RealHost, sources: &[Source]) -> io::Result<Box<dyn ProbeChild>> {
    let (output, writer) = UnixStream::pair()?;
    output.set_nonblocking(true)?;
    let requests = sources
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()?;
    let child = Command::new(std::env::current_exe()?)
        .arg(COMMAND)
        .arg(&host.root)
        .args(requests)
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(writer))
        .stderr(Stdio::null())
        .spawn()?;
    Ok(Box::new(Process {
        child,
        output,
        reply: Vec::new(),
    }))
}

/// Worker entry point. The blocking reads all happen here, including metadata and statvfs.
pub fn worker(mut args: impl Iterator<Item = std::ffi::OsString>) -> io::Result<()> {
    let root = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let sources = args
        .map(|arg| serde_json::from_slice::<Source>(arg.as_encoded_bytes()))
        .collect::<Result<Vec<_>, _>>()?;
    let host = RealHost {
        root: PathBuf::from(root),
    };
    let items: Vec<_> = sources
        .iter()
        .map(|source| probe_source(&host, source))
        .collect();
    serde_json::to_writer(io::stdout().lock(), &items)?;
    Ok(())
}

type Sources = Vec<(usize, Source)>;

struct Running {
    mount: String,
    sources: Sources,
    child: Box<dyn ProbeChild>,
}

/// Keep one instance for the lifetime of the monitor and reuse it across backup rounds.
#[derive(Default)]
pub struct MountProbes {
    abandoned: BTreeMap<String, Box<dyn ProbeChild>>,
    misses: BTreeMap<String, u8>,
    last_started: Option<String>,
}

impl MountProbes {
    pub(crate) fn round(
        &mut self,
        host: &dyn Host,
        groups: BTreeMap<String, Sources>,
        items: &mut [Option<Item>],
        deadline: Instant,
    ) {
        self.abandoned.retain(|_, child| !child.try_reap());
        self.misses.retain(|mount, _| groups.contains_key(mount));
        let mut pending = VecDeque::new();
        for (mount, sources) in groups {
            if self.abandoned.contains_key(&mount) {
                self.missed(&mount, sources, items);
            } else {
                pending.push_back((mount, sources));
            }
        }
        // Continue after the last mount attempted so a full round cannot starve later mounts.
        if let Some(last) = &self.last_started {
            let offset = pending.partition_point(|(mount, _)| mount <= last);
            pending.rotate_left(offset);
        }
        let mut running = Vec::<Running>::new();
        while Instant::now() < deadline {
            while running.len() + self.abandoned.len() < MAX_CHILDREN
                && Instant::now() < deadline
                && let Some((mount, sources)) = pending.pop_front()
            {
                self.last_started = Some(mount.clone());
                let request = sources
                    .iter()
                    .map(|(_, source)| source.clone())
                    .collect::<Vec<_>>();
                match host.start_backup_probe(&request) {
                    Ok(child) => running.push(Running {
                        mount,
                        sources,
                        child,
                    }),
                    Err(_) => {
                        self.misses.remove(&mount);
                        unavailable(sources, items, "the share probe could not start");
                    }
                }
            }
            let mut index = 0;
            while index < running.len() && Instant::now() < deadline {
                let result = match running[index].child.try_result() {
                    Ok(None) => {
                        index += 1;
                        continue;
                    }
                    result => result,
                };
                let job = running.swap_remove(index);
                self.misses.remove(&job.mount);
                match result {
                    Ok(Some(reply)) if reply.len() == job.sources.len() => {
                        for ((index, _), item) in job.sources.into_iter().zip(reply) {
                            items[index] = Some(item);
                        }
                    }
                    _ => {
                        self.abandon(&job.mount, job.child);
                        unavailable(
                            job.sources,
                            items,
                            "the share probe returned no usable result",
                        );
                    }
                }
            }
            if running.is_empty() && (pending.is_empty() || self.abandoned.len() == MAX_CHILDREN) {
                break;
            }
            std::thread::sleep(
                POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())),
            );
        }
        for job in running {
            self.abandon(&job.mount, job.child);
            self.missed(&job.mount, job.sources, items);
        }
        for (mount, sources) in pending {
            self.misses.remove(&mount);
            unavailable(sources, items, "the share probe did not start this round");
        }
    }

    fn abandon(&mut self, mount: &str, mut child: Box<dyn ProbeChild>) {
        child.kill();
        if !child.try_reap() {
            self.abandoned.insert(mount.into(), child);
        }
    }

    fn missed(&mut self, mount: &str, sources: Sources, items: &mut [Option<Item>]) {
        let misses = self.misses.entry(mount.into()).or_default();
        *misses = (*misses + 1).min(3);
        let (state, detail) = if *misses == 3 {
            (State::Down, "the share does not answer")
        } else {
            (State::Unknown, "the share probe timed out")
        };
        for (index, source) in sources {
            items[index] = Some(unavailable_item(&source, state, detail));
        }
    }
}

fn unavailable(sources: Sources, items: &mut [Option<Item>], detail: &str) {
    for (index, source) in sources {
        items[index] = Some(unavailable_item(&source, State::Unknown, detail));
    }
}

fn unavailable_item(source: &Source, state: State, detail: &str) -> Item {
    Item::new(&item_name(source), state, Weight::Item, detail)
        .with_values(serde_json::json!({"origin": source.origin, "path": source.path}))
}
