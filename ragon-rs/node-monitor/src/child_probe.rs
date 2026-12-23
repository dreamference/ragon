//! Isolated backup reads (§11.2). A killed child can remain in uninterruptible kernel
//! sleep, so it keeps its mount slot until reaped.

use crate::backup::{MountEntry, Source, item_name, probe_group};
use crate::host::{Host, RealHost};
use crate::{Item, State, Weight};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read};
#[cfg(unix)]
use std::os::fd::OwnedFd;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
#[cfg(not(unix))]
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DEADLINE: Duration = Duration::from_secs(20);
const MAX_RUNNING: usize = 4;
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

#[cfg(unix)]
struct Process {
    child: Child,
    output: UnixStream,
    reply: Vec<u8>,
}

#[cfg(unix)]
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

#[cfg(not(unix))]
#[derive(Default)]
struct PipeBuffer {
    reply: Vec<u8>,
    error: Option<io::Error>,
}

#[cfg(not(unix))]
struct Process {
    child: Child,
    buffer: Arc<Mutex<PipeBuffer>>,
    reader: Option<std::thread::JoinHandle<()>>,
}

#[cfg(not(unix))]
impl ProbeChild for Process {
    fn try_result(&mut self) -> io::Result<Option<Vec<Item>>> {
        let status = self.child.try_wait()?;
        if status.is_some()
            && let Some(reader) = self.reader.take()
        {
            let _ = reader.join();
        }
        let mut guard = self.buffer.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(err) = guard.error.take() {
            return Err(err);
        }
        if guard.reply.len() > MAX_REPLY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "mount reply too large",
            ));
        }
        match status {
            Some(status) if status.success() => Ok(Some(serde_json::from_slice(&guard.reply)?)),
            Some(_) => Err(io::Error::other("mount probe exited unsuccessfully")),
            None => Ok(None),
        }
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        if let Ok(mut guard) = self.buffer.lock() {
            guard.reply = Vec::new();
        }
    }

    fn try_reap(&mut self) -> bool {
        let reaped = matches!(self.child.try_wait(), Ok(Some(_)));
        if reaped && let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        reaped
    }
}

/// Re-executes the monitor with only the sources on this mount, with no shell.
#[cfg(unix)]
pub(crate) fn spawn(
    executable: &Path,
    root: &Path,
    mount: &str,
    sources: &[Source],
) -> io::Result<Box<dyn ProbeChild>> {
    let (output, writer) = UnixStream::pair()?;
    output.set_nonblocking(true)?;
    let requests = sources
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()?;
    let child = Command::new(executable)
        .arg(COMMAND)
        .arg(root)
        .arg(mount)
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

#[cfg(not(unix))]
pub(crate) fn spawn(
    executable: &Path,
    root: &Path,
    mount: &str,
    sources: &[Source],
) -> io::Result<Box<dyn ProbeChild>> {
    use std::io::Write;
    let payload = serde_json::to_vec(sources)?;
    let mut child = Command::new(executable)
        .arg(COMMAND)
        .arg(root)
        .arg(mount)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        });
    }
    let mut stdout = child.stdout.take().expect("worker stdout is piped");
    let buffer = Arc::new(Mutex::new(PipeBuffer::default()));
    let shared = Arc::clone(&buffer);
    let reader = std::thread::spawn(move || {
        let mut chunk = [0u8; 8192];
        loop {
            match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.reply.len() <= MAX_REPLY_BYTES {
                        let keep = n.min(MAX_REPLY_BYTES + 1 - guard.reply.len());
                        guard.reply.extend_from_slice(&chunk[..keep]);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    guard.error = Some(e);
                    break;
                }
            }
        }
    });
    Ok(Box::new(Process {
        child,
        buffer,
        reader: Some(reader),
    }))
}

/// Worker entry point. The blocking reads all happen here, including metadata and statvfs.
pub fn worker(mut args: impl Iterator<Item = std::ffi::OsString>) -> io::Result<()> {
    let root = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let mount = args.next().ok_or(io::ErrorKind::InvalidInput)?;
    let mount = mount.to_str().ok_or(io::ErrorKind::InvalidInput)?;
    #[cfg(unix)]
    let sources = args
        .map(|arg| serde_json::from_slice::<Source>(arg.as_encoded_bytes()))
        .collect::<Result<Vec<_>, _>>()?;
    #[cfg(not(unix))]
    let sources = {
        let from_args = args
            .map(|arg| serde_json::from_slice::<Source>(arg.as_encoded_bytes()))
            .collect::<Result<Vec<_>, _>>()?;
        if from_args.is_empty() {
            serde_json::from_reader(io::stdin().lock())?
        } else {
            from_args
        }
    };
    let host = RealHost::new(PathBuf::from(root));
    let items = probe_group(&host, mount, &sources);
    serde_json::to_writer(io::stdout().lock(), &items)?;
    Ok(())
}

type Sources = Vec<(usize, Source)>;

struct Running {
    mount: String,
    sources: Sources,
    child: Box<dyn ProbeChild>,
    initial_batch: bool,
}

struct Abandoned {
    child: Box<dyn ProbeChild>,
    reached_deadline: bool,
}

/// Keep one instance for the lifetime of the monitor and reuse it across backup rounds.
#[derive(Default)]
pub struct MountProbes {
    abandoned: BTreeMap<String, Abandoned>,
    misses: BTreeMap<String, u8>,
    last_initial_attempt: Option<String>,
}

impl MountProbes {
    pub(crate) fn retain_mounted(&mut self, table: &[MountEntry]) {
        self.misses
            .retain(|mount, _| table.iter().any(|entry| &entry.point == mount));
    }

    pub(crate) fn round(
        &mut self,
        host: &dyn Host,
        groups: BTreeMap<String, Sources>,
        items: &mut [Option<Item>],
        budget: Duration,
    ) {
        self.round_with(
            groups,
            items,
            budget,
            |mount, sources| host.start_backup_probe(mount, sources),
            Instant::now,
            std::thread::sleep,
        );
    }

    fn round_with(
        &mut self,
        groups: BTreeMap<String, Sources>,
        items: &mut [Option<Item>],
        budget: Duration,
        mut start: impl FnMut(&str, &[Source]) -> io::Result<Box<dyn ProbeChild>>,
        now: impl Fn() -> Instant,
        sleep: impl Fn(Duration),
    ) {
        let deadline = now() + budget;
        self.abandoned.retain(|_, job| !job.child.try_reap());
        let mut pending = VecDeque::new();
        for (mount, sources) in groups {
            match self.abandoned.get(&mount) {
                // Even a deferred replacement counts if it is still unreaped in a later round.
                Some(job) if job.reached_deadline => self.missed(&mount, sources, items),
                Some(_) => self.inconclusive(
                    &mount,
                    sources,
                    items,
                    "the previous share probe has not exited",
                ),
                None => pending.push_back((mount, sources)),
            }
        }
        // Start after the last initial admission so deferred mounts move forward.
        if let Some(last) = &self.last_initial_attempt {
            let offset = pending.partition_point(|(mount, _)| mount <= last);
            pending.rotate_left(offset);
        }
        let mut running = Vec::<Running>::new();
        let mut initial_batch = true;
        while now() < deadline {
            // Abandoned children keep their own mount keys. Active slots stay available for
            // other mounts even when the kernel cannot reap the abandoned ones.
            while running.len() < MAX_RUNNING
                && now() < deadline
                && let Some((mount, sources)) = pending.pop_front()
            {
                if initial_batch {
                    self.last_initial_attempt = Some(mount.clone());
                }
                let request = sources
                    .iter()
                    .map(|(_, source)| source.clone())
                    .collect::<Vec<_>>();
                match start(&mount, &request) {
                    Ok(child) => running.push(Running {
                        mount,
                        sources,
                        child,
                        initial_batch,
                    }),
                    Err(_) => {
                        self.inconclusive(&mount, sources, items, "the share probe could not start")
                    }
                }
            }
            // Only initial admissions advance rotation and count as a miss at cutoff.
            // Replacements share the remaining time and can be deferred.
            initial_batch = false;
            let mut index = 0;
            while index < running.len() && now() < deadline {
                let result = match running[index].child.try_result() {
                    Ok(None) => {
                        index += 1;
                        continue;
                    }
                    result => result,
                };
                let job = running.swap_remove(index);
                match result {
                    Ok(Some(reply)) if reply.len() == job.sources.len() => {
                        self.misses.remove(&job.mount);
                        for ((index, _), item) in job.sources.into_iter().zip(reply) {
                            items[index] = Some(item);
                        }
                    }
                    _ => {
                        self.abandon(&job.mount, job.child, false);
                        self.inconclusive(
                            &job.mount,
                            job.sources,
                            items,
                            "the share probe returned no usable result",
                        );
                    }
                }
            }
            if running.is_empty() && pending.is_empty() {
                break;
            }
            sleep(POLL_INTERVAL.min(deadline.saturating_duration_since(now())));
        }
        for job in running {
            self.abandon(&job.mount, job.child, true);
            if job.initial_batch {
                self.missed(&job.mount, job.sources, items);
            } else {
                self.inconclusive(
                    &job.mount,
                    job.sources,
                    items,
                    "the share probe was deferred at the round deadline",
                );
            }
        }
        for (mount, sources) in pending {
            self.inconclusive(
                &mount,
                sources,
                items,
                "the share probe did not start this round",
            );
        }
    }

    fn abandon(&mut self, mount: &str, mut child: Box<dyn ProbeChild>, reached_deadline: bool) {
        child.kill();
        if !child.try_reap() {
            self.abandoned.insert(
                mount.into(),
                Abandoned {
                    child,
                    reached_deadline,
                },
            );
        }
    }

    fn missed(&mut self, mount: &str, sources: Sources, items: &mut [Option<Item>]) {
        let misses = self.misses.entry(mount.into()).or_default();
        *misses = (*misses + 1).min(3);
        self.inconclusive(mount, sources, items, "the share probe timed out");
    }

    fn inconclusive(
        &self,
        mount: &str,
        sources: Sources,
        items: &mut [Option<Item>],
        detail: &str,
    ) {
        let (state, detail) = if self.misses.get(mount) == Some(&3) {
            (State::Down, "the share does not answer")
        } else {
            (State::Unknown, detail)
        };
        for (index, source) in sources {
            items[index] = Some(unavailable_item(&source, state, detail));
        }
    }
}

fn unavailable_item(source: &Source, state: State, detail: &str) -> Item {
    Item::new(&item_name(source), state, Weight::Item, detail)
        .with_values(serde_json::json!({"origin": source.origin, "path": source.path}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::Origin;
    use crate::fake::FakeHost;

    fn shares(count: usize) -> (FakeHost, BTreeMap<String, Sources>) {
        let mut host = FakeHost::default();
        let mut table = "36 1 8:1 / / rw - ext4 /dev/sda1 rw\n".to_string();
        let groups = ('a'..='f')
            .take(count)
            .enumerate()
            .map(|(index, name)| {
                let mount = format!("/mnt/{name}");
                let id = index + 40;
                table.push_str(&format!(
                    "{id} 36 0:{id} / {mount} rw - nfs4 srv:/{name} rw\n"
                ));
                let source = Source {
                    path: mount.clone(),
                    mount: true,
                    origin: Origin::File,
                    every_secs: Some(3600),
                };
                (mount, vec![(index, source)])
            })
            .collect();
        host = host
            .file("/proc/self/mountinfo", &table)
            .stat("/mnt/e", true, 0, 0)
            .dir("/mnt/e", &["latest"])
            .stat("/mnt/e/latest", false, 1, 0)
            .volume("/mnt/e", 1, 100, 50);
        (host, groups)
    }

    #[test]
    fn slow_initial_starts_share_one_round_deadline() {
        let (mut host, groups) = shares(5);
        host.hung_backups.push("/mnt/a".into());
        let mut probes = MountProbes::default();
        let mut items = vec![None; 5];
        let budget = Duration::from_secs(20);
        let begin = Instant::now();
        let clock = std::cell::Cell::new(begin);
        let advance = |duration| clock.set(clock.get() + duration);
        let mut attempts = Vec::new();

        probes.round_with(
            groups.clone(),
            &mut items,
            budget,
            |mount, sources| {
                attempts.push(mount.to_owned());
                match mount {
                    "/mnt/a" => {
                        advance(Duration::from_secs(4));
                        host.start_backup_probe(mount, sources)
                    }
                    "/mnt/b" | "/mnt/c" => {
                        advance(Duration::from_secs(8));
                        Err(io::ErrorKind::WouldBlock.into())
                    }
                    _ => panic!("unexpected admission: {mount}"),
                }
            },
            || clock.get(),
            advance,
        );

        assert_eq!(clock.get(), begin + budget);
        assert_eq!(attempts, ["/mnt/a", "/mnt/b", "/mnt/c"]);
        assert_eq!(host.backup_kills.get(), 1);
        assert!(probes.abandoned["/mnt/a"].reached_deadline);
        assert_eq!(probes.misses.len(), 1);
        assert_eq!(probes.misses["/mnt/a"], 1);
        for item in &items[1..3] {
            assert_eq!(
                item.as_ref().unwrap().detail,
                "the share probe could not start"
            );
        }
        for item in &items[3..] {
            assert_eq!(
                item.as_ref().unwrap().detail,
                "the share probe did not start this round"
            );
        }

        attempts.clear();
        probes.round_with(
            groups,
            &mut items,
            budget,
            |mount, sources| {
                attempts.push(mount.to_owned());
                host.start_backup_probe(mount, sources)
            },
            || clock.get(),
            advance,
        );
        assert_eq!(attempts, ["/mnt/d", "/mnt/e", "/mnt/b", "/mnt/c"]);
        assert_eq!(items[4].as_ref().unwrap().state, State::Ok);
        assert_eq!(probes.misses["/mnt/a"], 2);
    }

    #[test]
    fn four_unreaped_children_leave_capacity_for_a_healthy_share() {
        let (mut host, groups) = shares(5);
        host.hung_backups = groups.keys().take(4).cloned().collect();
        let mut mounts = MountProbes::default();
        let mut items = vec![None; 5];
        let budget = Duration::from_millis(35);
        mounts.round(&host, groups.clone(), &mut items, budget);
        assert_eq!(mounts.abandoned.len(), 4);
        assert_eq!(host.backup_starts.borrow().len(), 4);
        assert!(items[4].as_ref().unwrap().detail.contains("did not start"));

        mounts.round(&host, groups, &mut items, budget);
        assert_eq!(mounts.abandoned.len(), 4);
        assert_eq!(host.backup_starts.borrow().len(), 5);
        assert_eq!(items[4].as_ref().unwrap().state, State::Ok);
    }

    #[test]
    fn a_replacement_near_the_deadline_is_deferred_if_its_reply_is_not_ready() {
        let (mut host, groups) = shares(5);
        host.hung_backups = groups.keys().skip(1).take(3).cloned().collect();
        host.backup_delay
            .insert("/mnt/a".into(), Duration::from_millis(170));
        host.backup_delay
            .insert("/mnt/e".into(), Duration::from_millis(170));
        let mut mounts = MountProbes::default();
        let mut items = vec![None; 5];
        let budget = Duration::from_millis(240);
        mounts.round(&host, groups.clone(), &mut items, budget);
        assert_eq!(host.backup_starts.borrow().last().unwrap(), &["/mnt/e"]);
        assert_eq!(items[4].as_ref().unwrap().state, State::Unknown);
        assert!(items[4].as_ref().unwrap().detail.contains("deferred"));
        assert!(!mounts.misses.contains_key("/mnt/e"));
        for expected in [State::Unknown, State::Unknown, State::Down] {
            mounts.round(&host, groups.clone(), &mut items, budget);
            assert_eq!(items[4].as_ref().unwrap().state, expected);
        }
        assert_eq!(
            items[4].as_ref().unwrap().detail,
            "the share does not answer"
        );
        assert_eq!(
            host.backup_starts
                .borrow()
                .iter()
                .filter(|paths| paths[0] == "/mnt/e")
                .count(),
            1
        );

        host.reap_backup.set(true);
        let mut mounts = MountProbes::default();
        mounts.round(&host, groups.clone(), &mut items, budget);
        assert!(items[4].as_ref().unwrap().detail.contains("deferred"));
        mounts.round(&host, groups, &mut items, budget);
        assert_eq!(items[4].as_ref().unwrap().state, State::Ok);
    }

    #[test]
    fn skipped_reapable_shares_keep_their_misses_and_reach_down() {
        let (mut host, groups) = shares(6);
        host.hung_backups = groups.keys().cloned().collect();
        host.reap_backup.set(true);
        let mut mounts = MountProbes::default();
        let mut items = vec![None; 6];
        let budget = Duration::from_millis(35);

        for _ in 0..6 {
            mounts.round(&host, groups.clone(), &mut items, budget);
        }
        assert_eq!(host.backup_starts.borrow().len(), 6 * MAX_RUNNING);
        assert!(mounts.abandoned.is_empty());
        for item in items.into_iter().map(Option::unwrap) {
            assert_eq!(item.state, State::Down, "{}", item.name);
            assert_eq!(item.detail, "the share does not answer");
        }
    }
}
