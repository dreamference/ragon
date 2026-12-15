//! The sidecars of a node whose supervisor runs them (a Windows node; interface I3 of the 0.9.11
//! Windows pieces).
//!
//! On a Linux node `ragon web` reaches its sidecars on fixed loopback ports (sidecars.rs, forge.rs).
//! On a node whose supervisor holds them, the supervisor passes `RAGON_NODE_DIR` to every sidecar
//! and writes `<node dir>\node\sidecars-state.json` (I2: id, state, port, ports, ...); this server reads that file
//! and nothing else, so a port changed in the settings is followed, and it serves the same routes as
//! on Linux: `/api/transcribe` to `voice`, `/forge/` to `forge`, image files from `image-search`'s
//! store. A sidecar that starts on demand (voice and images on a 64 GB node) is started with
//! `ragon server sidecar start <id>` and waited for until its port answers.

use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

/// The variable the supervisor sets for its sidecars: the node's state root (`%ProgramData%\Ragon`).
pub const NODE_DIR_VAR: &str = "RAGON_NODE_DIR";
/// The supervisor's state file, under the node dir (I2: its state folder `node`).
pub const STATE_FILE: &str = "node/sidecars-state.json";
/// How long an on-demand sidecar may take to answer after its start request.
pub const START_WAIT: Duration = Duration::from_secs(90);

/// One sidecar as the supervisor reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sidecar {
    pub id: String,
    pub port: u16,
    pub state: String,
}

/// The node dir this server was started under, when a supervisor started it.
pub fn node_dir_from(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value.filter(|dir| !dir.is_empty()).map(PathBuf::from)
}

/// The sidecars in the state file: a list of entries, `{"sidecars": [...]}`, or an object keyed by
/// id. An unreadable file is no sidecars; an entry without an id or a port is skipped.
pub fn read(node_dir: &Path) -> Vec<Sidecar> {
    let Some(value) = std::fs::read_to_string(node_dir.join(STATE_FILE)).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()) else {
        return Vec::new();
    };
    let entry = |id: Option<&str>, item: &Value| -> Option<Sidecar> {
        let id = id.or_else(|| item.get("id").and_then(Value::as_str))?.trim().to_string();
        // I2: `ports` by name, `port` the first; the HTTP port is the one this server proxies to.
        let port = item.pointer("/ports/http").and_then(Value::as_u64).or_else(|| item.get("port").and_then(Value::as_u64))?;
        let port = u16::try_from(port).ok().filter(|port| *port != 0)?;
        let state = item.get("state").and_then(Value::as_str).unwrap_or("").to_string();
        (!id.is_empty()).then_some(Sidecar { id, port, state })
    };
    match &value {
        Value::Array(items) => items.iter().filter_map(|item| entry(None, item)).collect(),
        Value::Object(map) => match map.get("sidecars") {
            Some(Value::Array(items)) => items.iter().filter_map(|item| entry(None, item)).collect(),
            _ => map.iter().filter_map(|(id, item)| entry(Some(id), item)).collect(),
        },
        _ => Vec::new(),
    }
}

/// `127.0.0.1:<port>` of sidecar `id`, whatever its state: its port is known while it is stopped.
pub fn addr(sidecars: &[Sidecar], id: &str) -> Option<String> {
    sidecars.iter().find(|sidecar| sidecar.id == id).map(|sidecar| format!("127.0.0.1:{}", sidecar.port))
}

/// What `serve` configures on a supervised node: the speech service's address, the forge's URL and
/// the image store, from the state file, each falling back to the Linux default when the file does
/// not name it.
pub struct Routes {
    pub speech_addr: String,
    pub forge_url: Option<String>,
    pub images_dir: Option<PathBuf>,
}

pub fn routes(node_dir: &Path) -> Routes {
    let sidecars = read(node_dir);
    Routes {
        speech_addr: addr(&sidecars, "voice").unwrap_or_else(|| crate::sidecars::SPEECH_ADDR.to_string()),
        forge_url: addr(&sidecars, "forge").map(|addr| format!("http://{addr}")),
        // I2: a sidecar's data lives in `<node dir>\<id>\`; the image service keeps its files in
        // `images` there, as its Linux store's last folder.
        images_dir: sidecars.iter().any(|sidecar| sidecar.id == "image-search").then(|| node_dir.join("image-search").join("images")),
    }
}

/// The command that asks the supervisor to start an on-demand sidecar (rel11-w-shared's D1).
pub fn start_command(ragon: &Path, id: &str) -> (PathBuf, Vec<String>) {
    (ragon.to_path_buf(), vec!["server".into(), "sidecar".into(), "start".into(), id.to_string()])
}

/// Asks for sidecar `id` and waits until `addr` accepts a connection, at most `wait`.
pub async fn start_and_wait(ragon: &Path, id: &str, addr: &str, wait: Duration) -> bool {
    let (program, args) = start_command(ragon, id);
    let asked = tokio::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .is_ok_and(|status| status.success());
    if !asked {
        return false;
    }
    let deadline = tokio::time::Instant::now() + wait;
    while tokio::time::Instant::now() < deadline {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-node-sidecars-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("node")).unwrap();
        dir
    }

    #[test]
    fn the_state_file_is_read_in_any_of_its_shapes() {
        let dir = scratch("shapes");
        assert_eq!(read(&dir), Vec::new(), "no file: no sidecars");
        let file = dir.join(STATE_FILE);
        std::fs::write(&file, r#"[{"id":"voice","port":8100,"state":"running","pid":4}]"#).unwrap();
        assert_eq!(read(&dir), [Sidecar { id: "voice".into(), port: 8100, state: "running".into() }]);
        std::fs::write(&file, r#"{"sidecars":[{"id":"forge","port":3200,"state":"stopped"},{"id":"bad"},{"port":1}]}"#).unwrap();
        assert_eq!(read(&dir), [Sidecar { id: "forge".into(), port: 3200, state: "stopped".into() }]);
        std::fs::write(&file, r#"{"voice":{"port":8101,"state":"healthy"}}"#).unwrap();
        assert_eq!(read(&dir), [Sidecar { id: "voice".into(), port: 8101, state: "healthy".into() }]);
        // The supervisor's own card (rel11/w-shared fleet.rs): the named HTTP port wins.
        std::fs::write(&file, r#"[{"id":"forge","label":"Forge","state":"running","running":true,"enabled":true,"pid":9,"port":2222,"ports":{"ssh":2222,"http":3000},"bind":"lan","memoryBytes":null,"reason":null,"line":"Forge (forge): running"}]"#).unwrap();
        assert_eq!(read(&dir), [Sidecar { id: "forge".into(), port: 3000, state: "running".into() }]);
        std::fs::write(&file, r#"{"voice":{"port":70000}}"#).unwrap();
        assert_eq!(read(&dir), Vec::new(), "no port of 16 bits");
        std::fs::write(&file, "{half").unwrap();
        assert_eq!(read(&dir), Vec::new());
    }

    #[test]
    fn the_routes_follow_the_state_file_and_fall_back_to_the_linux_ports() {
        let dir = scratch("routes");
        let plain = routes(&dir);
        assert_eq!((plain.speech_addr.as_str(), plain.forge_url, plain.images_dir), (crate::sidecars::SPEECH_ADDR, None, None));
        std::fs::write(
            dir.join(STATE_FILE),
            r#"[{"id":"voice","port":8111,"state":"stopped"},{"id":"forge","port":3210,"state":"running"},{"id":"image-search","port":8768,"state":"running"}]"#,
        )
        .unwrap();
        let moved = routes(&dir);
        assert_eq!(moved.speech_addr, "127.0.0.1:8111", "a stopped on-demand sidecar still has its port");
        assert_eq!(moved.forge_url.as_deref(), Some("http://127.0.0.1:3210"));
        assert_eq!(moved.images_dir, Some(dir.join("image-search").join("images")));
    }

    #[test]
    fn an_on_demand_sidecar_is_asked_for_through_the_supervisor() {
        let (program, args) = start_command(Path::new("C:/Ragon/bin/ragon.exe"), "voice");
        assert_eq!(program, PathBuf::from("C:/Ragon/bin/ragon.exe"));
        assert_eq!(args, ["server", "sidecar", "start", "voice"]);
        assert_eq!(node_dir_from(None), None);
        assert_eq!(node_dir_from(Some("".into())), None);
        assert_eq!(node_dir_from(Some("C:/ProgramData/Ragon".into())), Some(PathBuf::from("C:/ProgramData/Ragon")));
    }

    #[tokio::test]
    async fn a_start_that_the_supervisor_refuses_or_that_never_answers_is_no_start() {
        let dir = scratch("start");
        // A program that does not exist: the request fails at once.
        assert!(!start_and_wait(&dir.join("no-ragon"), "voice", "127.0.0.1:9", Duration::from_secs(1)).await);
        #[cfg(unix)]
        {
            // A supervisor that accepts, and a port that answers: started.
            let fake = dir.join("ragon");
            std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            assert!(start_and_wait(&fake, "voice", &addr, Duration::from_secs(5)).await);
            drop(listener);
            // Accepted but nothing listens within the wait (the discard port, which no test
            // binds, rather than a freed ephemeral port another test may take): no start.
            assert!(!start_and_wait(&fake, "voice", "127.0.0.1:9", Duration::from_millis(700)).await);
        }
    }
}
