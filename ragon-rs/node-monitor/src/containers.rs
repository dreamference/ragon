//! Crashed containers of a node where update rollback is set up (specs/DREAMFERENCE_RAGON_UPDATE_ROLLBACK.md
//! §7, tracker #1566). There Docker starts none by itself. When one has ended this asks
//! `ragon-containers.service` to look, by writing the file that its path unit waits for. The service
//! decides: it alone reads the update record and which containers a person stopped.

use crate::host::parse_http_response;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const STATE: &str = "/var/lib/ragon-update";
const DOCKER: &str = "/var/run/docker.sock";
/// Of `ragon-update-rollback` (its `containers.rs`), by the set-up of update rollback.
const ASK: &str = "containers.ask";
const SAVED: &str = "containers.json";
const LABEL: &str = "ragon.restart";
const RECORD: &str = "record.json";
/// While the record says one of these, the service starts nothing (`entry` in its `record.rs`).
const HOLDS: [&str; 3] = ["held", "checking", "repair"];
const ROUND: Duration = Duration::from_secs(10);
const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ANSWER: u64 = 4 << 20;
/// `{"status":["exited"]}`
const ENDED: &str = "/containers/json?all=1&filters=%7B%22status%22%3A%5B%22exited%22%5D%7D";
/// The path unit misses a file that is written while the service runs. After that many times the service
/// has seen this end and starts nothing: a person stopped the container.
const TIMES: u8 = 3;

#[derive(Deserialize)]
struct Record {
    state: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Ended {
    id: String,
    #[serde(default)]
    labels: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Whole {
    state: Run,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Run {
    finished_at: String,
}

pub struct Watch {
    state: PathBuf,
    docker: PathBuf,
    /// By container: when it ended, and how often the service was asked about that.
    asked: BTreeMap<String, (String, u8)>,
}

impl Watch {
    pub fn new(state: &Path, docker: &Path) -> Self {
        Self {
            state: state.into(),
            docker: docker.into(),
            asked: BTreeMap::new(),
        }
    }

    /// One look. Without the set-up nothing is read and nothing is asked.
    pub fn round(&mut self) -> io::Result<()> {
        let ask = self.state.join(ASK);
        if !ask.exists() {
            self.asked.clear();
            return Ok(());
        }
        // To ask now would use up the times, and what ended meanwhile would stay down.
        match std::fs::read(self.state.join(RECORD)) {
            Ok(record) => {
                let record: Record = serde_json::from_slice(&record)?;
                if HOLDS.contains(&record.state.as_str()) {
                    return Ok(());
                }
            }
            // The set-up was undone, and the service gives the containers back.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let saved: BTreeMap<String, serde_json::Value> =
            serde_json::from_slice(&std::fs::read(self.state.join(SAVED))?)?;
        let mut ended: Vec<Ended> = self.get(ENDED)?;
        ended.retain(|found| {
            let label = || found.labels.as_ref()?.get(LABEL);
            saved.contains_key(&found.id) || label().is_some()
        });
        let mut now = BTreeMap::new();
        let mut due = false;
        for found in ended {
            // It may be gone or started by now.
            let Ok(whole) = self.get::<Whole>(&format!("/containers/{}/json", found.id)) else {
                continue;
            };
            let at = whole.state.finished_at;
            let before = self.asked.get(&found.id).filter(|(end, _)| *end == at);
            let times = before.map_or(0, |(_, times)| *times);
            due |= times < TIMES;
            now.insert(found.id, (at, times.saturating_add(1).min(TIMES)));
        }
        self.asked = now;
        if due {
            std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&ask)?
                .write_all(b"a container ended\n")?;
        }
        Ok(())
    }

    /// An answer of Docker's own interface. The program `docker` would take more memory than the monitor has.
    fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> io::Result<T> {
        let start = Instant::now();
        let mut stream = UnixStream::connect(&self.docker)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        write!(
            stream,
            "GET {path} HTTP/1.0\r\nHost: docker\r\nConnection: close\r\n\r\n"
        )?;
        let mut raw = Vec::new();
        stream.take(MAX_ANSWER).read_to_end(&mut raw)?;
        let answer = parse_http_response(&raw, start.elapsed())?;
        if answer.status != 200 {
            return Err(io::Error::other(format!(
                "Docker answered {}",
                answer.status
            )));
        }
        Ok(serde_json::from_str(&answer.body)?)
    }
}

/// Looks until the process ends.
pub fn run() -> io::Result<()> {
    let mut watch = Watch::new(Path::new(STATE), Path::new(DOCKER));
    let mut said = String::new();
    loop {
        // A lasting fault is said once, not at every round.
        let fault = watch.round().err().map(|error| error.to_string());
        let fault = fault.unwrap_or_default();
        if fault != said && !fault.is_empty() {
            eprintln!("ended containers are not looked at: {fault}");
        }
        said = fault;
        std::thread::sleep(ROUND);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::net::UnixListener;
    use std::sync::{Arc, Mutex};

    /// Docker's interface: every ended container with its labels, and when it ended.
    type Containers = Arc<Mutex<Vec<(&'static str, serde_json::Value, &'static str)>>>;

    fn docker(path: &Path, containers: &Containers) {
        let (listener, containers) = (UnixListener::bind(path).unwrap(), containers.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut asked = Vec::new();
                while !asked.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    asked.extend(byte);
                }
                let asked = String::from_utf8(asked).unwrap();
                let path = asked.split(' ').nth(1).unwrap();
                let containers = containers.lock().unwrap();
                let body = if path == ENDED {
                    let all = containers.iter();
                    Some(
                        all.map(|(id, labels, _)| json!({"Id": id, "Labels": labels}))
                            .collect(),
                    )
                } else {
                    let found = containers
                        .iter()
                        .find(|(id, ..)| path == format!("/containers/{id}/json"));
                    found.map(|(_, _, end)| json!({"State": {"FinishedAt": end}}))
                };
                let (status, body) = body.map_or((404, json!({})), |body| (200, body));
                write!(stream, "HTTP/1.0 {status} x\r\n\r\n{body}").unwrap();
            }
        });
    }

    #[test]
    fn a_container_that_ended_is_shown_to_the_service_and_only_a_few_times() {
        let root = tempfile::tempdir().unwrap();
        let (state, socket) = (root.path(), root.path().join("docker.sock"));
        let containers = Containers::default();
        let mut watch = Watch::new(state, &socket);
        // Not set up: Docker is not even asked.
        watch.round().unwrap();
        std::fs::write(state.join(ASK), "").unwrap();
        std::fs::write(
            state.join(SAVED),
            r#"{"b1": {"name": "x", "restart": "always"}}"#,
        )
        .unwrap();
        let record = |now: &str| {
            std::fs::write(state.join(RECORD), format!(r#"{{"state": "{now}"}}"#)).unwrap();
        };
        watch.round().unwrap_err();
        docker(&socket, &containers);
        let mut asks = |rounds: usize| {
            let round = |_| {
                std::fs::write(state.join(ASK), "").unwrap();
                watch.round().unwrap();
                !std::fs::read_to_string(state.join(ASK)).unwrap().is_empty()
            };
            (0..rounds).map(round).filter(|asked| *asked).count()
        };
        let set = |now: &[(&'static str, serde_json::Value, &'static str)]| {
            *containers.lock().unwrap() = now.to_vec();
        };
        assert_eq!(asks(2), 0);
        // One of somebody else, and one that nobody wants started.
        set(&[("a1", json!(null), "1"), ("a2", json!({"x": "y"}), "1")]);
        assert_eq!(asks(2), 0);
        set(&[("b1", json!(null), "1")]);
        assert_eq!(asks(5), usize::from(TIMES));
        // It ran and ended again.
        set(&[("b1", json!(null), "2")]);
        assert_eq!(asks(5), usize::from(TIMES));
        // It ends while an update holds every start. It is shown when that is over.
        set(&[("b1", json!(null), "3")]);
        for now in HOLDS {
            record(now);
            assert_eq!(asks(5), 0);
        }
        record("stable");
        assert_eq!(asks(5), usize::from(TIMES));
        // One made after the set-up.
        set(&[
            ("b1", json!(null), "3"),
            ("c1", json!({"ragon.restart": "unless-stopped"}), "1"),
        ]);
        assert_eq!(asks(5), usize::from(TIMES));
        set(&[]);
        assert_eq!(asks(1), 0);
    }
}
