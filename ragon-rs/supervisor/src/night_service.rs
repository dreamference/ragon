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
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::beside::{Held, Manager, waits};
use crate::core::Engine;
use crate::job_service::{Work, no_service};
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
        place(&queue.join(HANDED), self.contents().as_bytes())
    }

    fn contents(&self) -> String {
        let level = if self.airgapped { "on" } else { "off" };
        Value::Object(vec![("host".into(), Value::str(self.host.as_str())), ("airgapped".into(), Value::str(level))]).to_json()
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

/// The node, the model server and the queue's folder in the arguments the launcher hands over for the
/// member `night`. The node is `Err` for a supervisor that is not the installed service.
pub fn of(args: &[String]) -> Option<(Result<String, String>, String, PathBuf)> {
    let after = |flag: &str| args.iter().position(|arg| arg == flag).and_then(|at| args.get(at + 1)).cloned();
    let node = after("--of-service").ok_or_else(|| after("--of-node").unwrap_or_else(|| crate::cli::DEFAULT_SERVICE_NAME.into()));
    Some((node, after("--host")?, PathBuf::from(after("--jobs-dir")?).with_file_name("night")))
}

/// The process of the fleet's member `night`, handed over with `args`; `airgapped` is the fleet's
/// flag. With `--of-node` it never starts, and says why.
#[cfg(windows)]
pub fn process(args: &[String], airgapped: Arc<AtomicBool>, level: Option<crate::cli::AirgapReader>) -> Option<Box<dyn Engine + Send>> {
    use crate::job_service::{Installed, program};
    let (service, host, queue) = of(args)?;
    let held = service.map(|service| Held::new(Work::Night, &service, program(&service), crate::start_guard::rescue()));
    Some(Box::new(NightService { held, host, queue, airgapped, level, manager: Installed }))
}

/// The service of the Night Shift tasks as a process that the node's supervisor starts and stops.
#[cfg_attr(not(windows), allow(dead_code, reason = "elsewhere only its tests make one"))]
struct NightService<M: Manager> {
    /// `Err`: the name of a node that is not the installed service.
    held: Result<Held<M::Service>, String>,
    host: String,
    queue: PathBuf,
    airgapped: Arc<AtomicBool>,
    level: Option<crate::cli::AirgapReader>,
    manager: M,
}

#[cfg_attr(not(windows), allow(dead_code, reason = "elsewhere only its tests make one"))]
impl<M: Manager> NightService<M> {
    fn permit(&self) -> impl Fn() -> io::Result<()> + use<M> {
        let level = self.level.clone();
        let gap = self.airgapped.clone();
        move || match level.as_ref().map(|read| read()) {
            Some(false) if !gap.load(Ordering::SeqCst) => Ok(()),
            Some(_) => Err(waits(AIRGAPPED.to_string())),
            None => Err(waits(crate::job_service::level_unknown("nobody here reads it"))),
        }
    }

    /// Publish an active gap before the stop. A publication error must block recovery,
    /// but must never prevent stopping the worker.
    fn recovery(&self) -> impl Fn() -> io::Result<()> + use<M> {
        let permit = self.permit();
        let host = self.host.clone();
        let queue = self.queue.clone();
        let gap = self.airgapped.clone();
        let published = self.held.is_ok() && gap.load(Ordering::SeqCst);
        let write = if published { Handed { host: host.clone(), airgapped: true }.write(&queue) } else { Ok(()) };
        move || {
            let check = || {
                if let Err(e) = &write { return Err(io::Error::new(e.kind(), e.to_string())); }
                let wanted = Handed { host: host.clone(), airgapped: gap.load(Ordering::SeqCst) };
                if !published || !wanted.airgapped {
                    wanted.write(&queue)?;
                }
                if std::fs::read(queue.join(HANDED))? != wanted.contents().as_bytes() || gap.load(Ordering::SeqCst) != wanted.airgapped {
                    return Err(io::Error::other("the air-gap state changed"));
                }
                permit()
            };
            check().map_err(|e| io::Error::new(e.kind(), format!("Night Shift hand-over could not be verified: {e}")))
        }
    }
}

impl<M: Manager> Engine for NightService<M> {
    fn start(&mut self) -> io::Result<u32> {
        let recover = self.recovery();
        let permit = self.permit();
        let held = self.held.as_mut().map_err(|name| waits(no_service(Work::Night, name)))?;
        let (host, queue) = (&self.host, &self.queue);
        let started = held.start(&self.manager, &recover, || {
            permit()?;
            Handed { host: host.clone(), airgapped: false }.write(queue)?;
            hand_config(queue)?;
            permit()
        });
        started.map_err(|e| if e.kind() == io::ErrorKind::AlreadyExists { waits(format!("{}: {e}", Work::Night.undone())) } else { e })
    }

    fn try_wait(&mut self) -> io::Result<Option<i32>> {
        let recover = self.recovery();
        let must_stop = self.permit()().is_err();
        let Ok(held) = &mut self.held else { return Ok(Some(-1)) };
        // Taken away while it ran: the start that follows says so.
        if !held.runs(&self.manager, &recover, must_stop)? {
            return Ok(Some(-1));
        }
        // A config that cannot be read leaves the window as it was.
        let _ = hand_config(&self.queue);
        Ok(None)
    }

    fn kill(&mut self) -> io::Result<()> {
        let recover = self.recovery();
        self.held.as_mut().map_or(Ok(()), |held| held.stop(&self.manager, &recover))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beside::tests::{Stand, State, held, recovered, set};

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
        assert_eq!((service.as_deref(), host.as_str(), queue), (Ok("ragon-node"), "http://h", PathBuf::from("state/night")));
        assert_eq!(of(&words("night node --host http://h --jobs-dir state/jobs --of-node my-node")).unwrap().0, Err("my-node".into()));
    }

    fn night(queue: &Path, airgapped: &Arc<AtomicBool>) -> NightService<Stand> {
        let manager = Stand::default();
        set(&manager, Work::Night, State::Guarded);
        let held = Ok(held(Work::Night));
        NightService { held, host: "http://h".into(), queue: queue.into(), airgapped: airgapped.clone(), level: Some(Arc::new(|| false)), manager }
    }

    #[test]
    fn a_stale_off_fleet_sample_cannot_authorize_a_night_service_start() {
        let queue = queue("live-level");
        let mut night = night(&queue, &Arc::new(AtomicBool::new(false)));
        night.level = Some(Arc::new(|| true));
        assert!(night.start().unwrap_err().to_string().contains("air-gapped"));
        night.level = None;
        assert!(night.start().is_err());
        assert!(night.manager.take().is_empty());
        std::fs::remove_dir_all(queue.parent().unwrap()).unwrap();
    }

    /// Trackers #1441 and #3882: also where the service starts through the guard of update rollback.
    #[test]
    fn the_air_gap_stops_the_running_night_service_and_its_end_brings_it_back() {
        let queue = queue("gap");
        let airgapped = Arc::new(AtomicBool::new(false));
        let mut night = night(&queue, &airgapped);
        night.start().unwrap();
        assert_eq!(Handed::read(&queue).unwrap(), Handed { host: "http://h".into(), airgapped: false });
        assert_eq!(night.try_wait().unwrap(), None);
        airgapped.store(true, Ordering::SeqCst);
        // It does not stop yet: it is not gone, and the next look tries again.
        night.manager.no_stop.set(true);
        assert!(night.try_wait().is_err());
        night.manager.no_stop.set(false);
        assert_eq!(night.try_wait().unwrap(), Some(-1));
        assert!(night.manager.running.borrow().is_empty());
        let refused = night.start().unwrap_err();
        assert_eq!((refused.kind(), refused.to_string()), (io::ErrorKind::WouldBlock, AIRGAPPED.to_string()));
        assert!(night.manager.running.borrow().is_empty());
        airgapped.store(false, Ordering::SeqCst);
        night.start().unwrap();
        assert_eq!(night.try_wait().unwrap(), None);
        night.kill().unwrap();
        assert!(night.manager.running.borrow().is_empty());
        let _ = std::fs::remove_dir_all(queue.parent().unwrap());
    }

    /// Tracker #4391: recovery also requires a fresh off.
    #[test]
    fn a_newer_worker_is_not_restarted_while_the_air_gap_is_on() {
        let ends: [fn(&mut NightService<Stand>) -> io::Error; 3] =
            [|night| night.start().unwrap_err(), |night| night.try_wait().unwrap_err(), |night| night.kill().unwrap_err()];
        for end in ends {
            let queue = queue("newer");
            let airgapped = Arc::new(AtomicBool::new(false));
            let mut night = night(&queue, &airgapped);
            night.start().unwrap();
            airgapped.store(true, Ordering::SeqCst);
            night.manager.replace_at_control.set(true);
            let said = end(&mut night).to_string();
            assert!(said.contains("did not start again") && said.contains(AIRGAPPED), "{said}");
            assert!(night.manager.running.borrow().is_empty());
            assert!(Handed::read(&queue).unwrap().airgapped);
            // The next look confirms that recovery left the service stopped.
            assert_eq!(night.try_wait().unwrap(), Some(-1));
            assert!(night.manager.running.borrow().is_empty());
            let _ = std::fs::remove_dir_all(queue.parent().unwrap());
        }
    }

    /// Tracker #3699: the worker executes a task when the node switches on, and its registration is no
    /// longer this node's: started once, recovered at once, and recovered at a later look.
    #[test]
    fn the_air_gap_ends_the_active_worker_whose_registration_is_lost() {
        for how in ["started", "immediate", "deferred", "by another"] {
            for unreadable in [false, true] {
                let queue = queue("lost");
                let airgapped = Arc::new(AtomicBool::new(false));
                let mut night = night(&queue, &airgapped);
                night.start().unwrap();
                let stand = night.manager.clone();
                if how != "started" {
                    let mut first = true;
                    recovered(&stand, Work::Night, how, || if std::mem::take(&mut first) { night.kill().is_err() } else { night.try_wait().is_err() });
                }
                stand.take();
                if unreadable { stand.unreadable.set(true); } else { set(&stand, Work::Night, State::Foreign); }
                airgapped.store(true, Ordering::SeqCst);
                assert_eq!(night.try_wait().unwrap(), Some(-1), "{how}");
                assert_eq!(stand.take(), ["end process ragon-node-night"], "{how}, unreadable: {unreadable}");
                assert!(stand.running.borrow().is_empty(), "{how}");
                let _ = std::fs::remove_dir_all(queue.parent().unwrap());
            }
        }
    }

    #[test]
    fn recovery_refuses_a_failed_write_with_a_readable_off_handover() {
        let queue = queue("failed-handover");
        let gap = Arc::new(AtomicBool::new(false));
        let mut night = night(&queue, &gap);
        night.start().unwrap();
        night.manager.take();
        // Atomic replacement cannot create its temporary file. The old file remains readable.
        std::fs::create_dir(queue.join(HANDED).with_extension("partial")).unwrap();
        gap.store(true, Ordering::SeqCst);
        night.manager.replace_at_control.set(true);
        let error = night.try_wait().unwrap_err();
        assert!(!Handed::read(&queue).unwrap().airgapped);
        assert_eq!(night.manager.take(), ["stop ragon-node-night"], "{error}");
        assert!(error.to_string().contains("hand-over"), "{error}");
        std::fs::remove_dir_all(queue.parent().unwrap()).unwrap();
    }

    #[test]
    fn recovery_requires_the_published_level_to_read_back() {
        let queue = queue("readback");
        let gap = Arc::new(AtomicBool::new(true));
        let night = night(&queue, &gap);
        let verify = night.recovery();
        // Both pass the worker's fail-closed read; neither confirms the requested write.
        std::fs::write(queue.join(HANDED), br#"{"host":"http://h"}"#).unwrap();
        assert!(Handed::read(&queue).unwrap().airgapped);
        assert!(verify().unwrap_err().to_string().contains("hand-over"));
        std::fs::remove_file(queue.join(HANDED)).unwrap();
        assert!(verify().unwrap_err().to_string().contains("hand-over"));
        std::fs::remove_dir_all(queue.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_missing_or_foreign_night_service_waits_and_says_what_to_do() {
        let queue = queue("foreign");
        let mut night = night(&queue, &Arc::new(AtomicBool::new(false)));
        for (state, why) in [
            (State::None, crate::job_service::missing(Work::Night, "ragon-node")),
            (State::Foreign, format!("{}: {}", Work::Night.undone(), crate::job_service::foreign(Work::Night, "ragon-node"))),
        ] {
            set(&night.manager, Work::Night, State::Plain);
            night.start().unwrap();
            night.manager.take();
            set(&night.manager, Work::Night, state);
            assert_eq!(night.try_wait().unwrap(), Some(-1), "{state:?}");
            assert_eq!(night.manager.take(), ["end process ragon-node-night"], "{state:?}: its own worker does not go on unseen");
            let refused = night.start().unwrap_err();
            assert_eq!((refused.kind(), refused.to_string()), (io::ErrorKind::WouldBlock, why));
        }
        // Not the installed service: what makes it, for the node of that name (#3885).
        night.held = Err("my-node".into());
        let refused = night.start().unwrap_err();
        assert_eq!((refused.kind(), refused.to_string()), (io::ErrorKind::WouldBlock, no_service(Work::Night, "my-node")));
        assert_eq!(night.try_wait().unwrap(), Some(-1));
        night.kill().unwrap();
        let _ = std::fs::remove_dir_all(queue.parent().unwrap());
    }
}
