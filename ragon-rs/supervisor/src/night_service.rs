//! The Night Shift tasks of other machines on a Windows node, under an account of their own (tracker
//! #1441): the service `<service>-night` ([`crate::job_service::Work::Night`]) runs `ragon night node`,
//! so a task's commands are refused the keys of the node's service. The node's fleet holds that
//! service as the process of its member `night`: shed, stopped and started again as before.
//!
//! The service has a profile of its own, so what the node's service knows is handed to it in the
//! queue's folder: the model server, the node's air-gap level (`node.json`, before each start) and the
//! node's `config.toml`, with the window. An air-gapped node keeps the service stopped: Windows cannot
//! cut the network of a task's commands (#3699). A level that turns on ends the task that runs; the
//! first run after the gap works it again.

use std::io;
use std::path::{Path, PathBuf};

use crate::json::{self, Value};

/// The hand-over in the queue's folder, and the copy of the node's config beside it.
const HANDED: &str = "node.json";
pub const CONFIG: &str = "config.toml";

/// Why no task runs on an air-gapped node.
pub const AIRGAPPED: &str = "the node is air-gapped and cannot cut the network of a task's commands; the Night Shift tasks wait until the gap is off";

/// What the node's service tells the one of the Night Shift tasks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handed {
    /// The node's model server.
    pub host: String,
    pub airgapped: bool,
}

impl Handed {
    /// Writes it in the queue's folder, whole or not at all.
    ///
    /// # Errors
    /// The file could not be written; the earlier one is then still there.
    pub fn write(&self, queue: &Path) -> io::Result<()> {
        let level = if self.airgapped { "on" } else { "off" };
        let text = Value::Object(vec![("host".into(), Value::str(self.host.as_str())), ("airgapped".into(), Value::str(level))]).to_json();
        place(&queue.join(HANDED), text.as_bytes())
    }

    /// Reads it. Only the word `off` is a node that is not air-gapped.
    ///
    /// # Errors
    /// There is none, or it names no model server: no task can run.
    pub fn read(queue: &Path) -> io::Result<Handed> {
        let path = queue.join(HANDED);
        let bad = |why: &str| io::Error::other(format!("{}: {why}", path.display()));
        let value = json::parse(&std::fs::read_to_string(&path).map_err(|e| bad(&e.to_string()))?).map_err(|_| bad("not JSON"))?;
        let text = |key: &str| value.get(key).and_then(Value::as_str);
        let host = text("host").ok_or_else(|| bad("names no model server"))?.to_string();
        Ok(Handed { host, airgapped: text("airgapped") != Some("off") })
    }
}

/// Copies the node's `config.toml` into the queue's folder when it is another one; none there, none here.
///
/// # Errors
/// It could not be read or written.
pub fn hand_config(queue: &Path) -> io::Result<()> {
    let read = |path: &Path| match std::fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        read => read.map(Some),
    };
    let (node, copy) = (read(&queue.with_file_name(CONFIG))?, queue.join(CONFIG));
    if node == read(&copy)? {
        return Ok(());
    }
    refuse_link(queue)?;
    match node {
        Some(text) => place(&copy, &text),
        None => std::fs::remove_file(&copy),
    }
}

/// Refuses `dir` when it is a link or no folder. A task may change these folders, so a link it left must
/// not lead the node's service, or an administrator's grant, to another one.
///
/// # Errors
/// It is one, or it is not there.
pub fn refuse_link(dir: &Path) -> io::Result<()> {
    if std::fs::symlink_metadata(dir)?.file_type().is_dir() {
        return Ok(());
    }
    Err(io::Error::other(format!("{} is a link; remove it", dir.display())))
}

fn place(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let partial = path.with_extension("partial");
    refuse_link(path.parent().unwrap_or(path))?;
    // One left there, or a link in its place: gone, never written through.
    match std::fs::remove_file(&partial) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    io::Write::write_all(&mut std::fs::OpenOptions::new().write(true).create_new(true).open(&partial)?, bytes)?;
    std::fs::rename(&partial, path)
}

/// The node service, the model server and the queue's folder in the arguments the launcher hands
/// over for the member `night`; the first is `None` for a supervisor that is not the installed service.
pub fn of(args: &[String]) -> Option<(Option<String>, String, PathBuf)> {
    let after = |flag: &str| args.iter().position(|arg| arg == flag).and_then(|at| args.get(at + 1)).cloned();
    Some((after("--of-service"), after("--host")?, PathBuf::from(after("--jobs-dir")?).with_file_name("night")))
}

#[cfg(windows)]
pub use windows::process;

#[cfg(windows)]
mod windows {
    use std::io;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::{AIRGAPPED, Handed, hand_config, of};
    use crate::core::Engine;
    use crate::job_service::{Work, installed, missing, no_service, program};
    use crate::windows_service as services;

    /// How long a stop may take: the end of the worker ends what it runs.
    const STOP: Duration = Duration::from_secs(25);

    /// The process of the fleet's member `night`, handed over with `args`; `airgapped` is the fleet's
    /// flag. Without `--of-service` it never starts, and says why.
    pub fn process(args: &[String], airgapped: Arc<AtomicBool>) -> Option<Box<dyn Engine + Send>> {
        let (service, host, queue) = of(args)?;
        Some(Box::new(NightService { service, host, queue, airgapped }))
    }

    struct NightService {
        service: Option<String>,
        host: String,
        queue: PathBuf,
        airgapped: Arc<AtomicBool>,
    }

    /// A start that waits for an administrator or for the end of the air gap: held with its reason and tried again, no crash.
    fn waits(why: String) -> io::Error {
        io::Error::new(io::ErrorKind::WouldBlock, why)
    }

    impl NightService {
        fn own(&self) -> io::Result<String> {
            let service = self.service.as_deref().ok_or_else(|| waits(no_service(Work::Night, crate::cli::DEFAULT_SERVICE_NAME)))?;
            match installed(Work::Night, service, &program(service)) {
                Ok(Some(_)) => Ok(Work::Night.name(service)),
                Ok(None) => Err(waits(missing(Work::Night, service))),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(waits(format!("{}: {e}", Work::Night.undone()))),
                Err(e) => Err(e),
            }
        }
    }

    impl Engine for NightService {
        fn start(&mut self) -> io::Result<u32> {
            let own = self.own()?;
            // One that an earlier supervisor left running was started with what that one knew.
            if services::query(&own)?.is_some_and(|found| found.state != "stopped") {
                services::stop(&own, STOP)?;
            }
            if self.airgapped.load(Ordering::SeqCst) {
                return Err(waits(AIRGAPPED.to_string()));
            }
            Handed { host: self.host.clone(), airgapped: false }.write(&self.queue)?;
            hand_config(&self.queue)?;
            services::start(&own)?;
            Ok(services::query(&own)?.map_or(0, |found| found.pid))
        }

        fn try_wait(&mut self) -> io::Result<Option<i32>> {
            // Taken away while it ran: the start that follows says so.
            let Ok(own) = self.own() else { return Ok(Some(-1)) };
            if services::query(&own)?.is_none_or(|found| found.state == "stopped") {
                return Ok(Some(-1));
            }
            if self.airgapped.load(Ordering::SeqCst) {
                services::stop(&own, STOP)?;
                return Ok(Some(-1));
            }
            // A config that cannot be read leaves the window as it was.
            let _ = hand_config(&self.queue);
            Ok(None)
        }

        fn kill(&mut self) -> io::Result<()> {
            match self.own() {
                Ok(own) => services::stop(&own, STOP),
                // Not there, or not ours: nothing of this node runs.
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(()),
                Err(e) => Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("night-service-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("night")).unwrap();
        root.join("night")
    }

    #[test]
    fn the_nodes_air_gap_reaches_the_night_service_and_an_unclear_one_is_on() {
        let queue = queue("level");
        assert!(Handed::read(&queue).is_err(), "nothing handed over: no task may run");
        for airgapped in [true, false] {
            let handed = Handed { host: "http://127.0.0.1:8000".into(), airgapped };
            handed.write(&queue).unwrap();
            assert_eq!(Handed::read(&queue).unwrap(), handed);
        }
        for level in ["", r#", "airgapped": "maybe""#, r#", "airgapped": false"#] {
            std::fs::write(queue.join(HANDED), format!(r#"{{"host": "h"{level}}}"#)).unwrap();
            assert!(Handed::read(&queue).unwrap().airgapped, "{level}");
        }
        std::fs::write(queue.join(HANDED), r#"{"airgapped": "off"}"#).unwrap();
        assert!(Handed::read(&queue).is_err());
        let _ = std::fs::remove_dir_all(queue.parent().unwrap());
    }

    #[test]
    fn the_nodes_config_follows_each_change_and_its_removal() {
        let queue = queue("config");
        let node = queue.with_file_name(CONFIG);
        hand_config(&queue).unwrap();
        assert!(!queue.join(CONFIG).exists());
        for text in ["[night]\nwindow = \"01:00-02:00\"\n", "[night]\nwindow = \"03:00-04:00\"\n"] {
            std::fs::write(&node, text).unwrap();
            hand_config(&queue).unwrap();
            assert_eq!(std::fs::read_to_string(queue.join(CONFIG)).unwrap(), text);
        }
        std::fs::remove_file(&node).unwrap();
        hand_config(&queue).unwrap();
        assert!(!queue.join(CONFIG).exists());
        let _ = std::fs::remove_dir_all(queue.parent().unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_a_task_left_leads_the_hand_over_nowhere() {
        let queue = queue("link");
        let keys = queue.with_file_name("keys");
        std::fs::create_dir(&keys).unwrap();
        std::fs::write(keys.join("key"), "secret").unwrap();
        let handed = Handed { host: "h".into(), airgapped: false };
        // In the place of the file that is written first.
        std::os::unix::fs::symlink(keys.join("key"), queue.join("node.partial")).unwrap();
        handed.write(&queue).unwrap();
        assert_eq!(std::fs::read_to_string(keys.join("key")).unwrap(), "secret");
        // In the place of the queue's folder.
        std::fs::remove_dir_all(&queue).unwrap();
        std::os::unix::fs::symlink(&keys, &queue).unwrap();
        std::fs::write(queue.with_file_name(CONFIG), "[night]\n").unwrap();
        assert!(handed.write(&queue).is_err());
        assert!(hand_config(&queue).is_err());
        assert_eq!(std::fs::read_dir(&keys).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(queue.parent().unwrap());
    }

    #[test]
    fn the_launchers_words_say_whose_service_it_is() {
        let words = |line: &str| line.split(' ').map(str::to_string).collect::<Vec<_>>();
        let (service, host, queue) = of(&words("night node --host http://h --jobs-dir state/jobs --of-service ragon-node")).unwrap();
        assert_eq!((service.as_deref(), host.as_str(), queue), (Some("ragon-node"), "http://h", PathBuf::from("state/night")));
        assert_eq!(of(&words("night node --host http://h --jobs-dir state/jobs")).unwrap().0, None);
    }
}
