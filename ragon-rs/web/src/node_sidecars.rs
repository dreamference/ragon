//! The sidecars of a node whose supervisor runs them (a Windows node; interface I3 of the 0.9.11
//! Windows pieces).
//!
//! On a Linux node `ragon web` reaches its sidecars on fixed loopback ports (sidecars.rs, forge.rs).
//! On a node whose supervisor holds them, the supervisor passes `RAGON_NODE_DIR` to every sidecar
//! and writes `sidecars-state.json` (I2: id, state, port, ports, ...) into its state folder, which
//! `RAGON_NODE_STATE_DIR` names (primary_only.rs). This server
//! reads that file at each request, never a copy taken at startup, so a port changed in the settings
//! is followed, and it serves the same routes as on Linux: `/api/transcribe` to `voice`, `/forge/` to
//! `forge`, image files from `image-search`'s store. A sidecar is ready when the supervisor says
//! `running` (its health check passed), not when its port accepts: a port another program holds
//! accepts too. One that starts on demand (voice and images on a 64 GB node) is asked for with
//! `ragon server sidecar start <id> --state-dir <dir>`, whose folder is the one the state is read in, and
//! nothing is sent to it until the state file there says running.

use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;

/// The variable the supervisor sets for its sidecars: the node's state root (`%ProgramData%\Ragon`).
pub const NODE_DIR_VAR: &str = "RAGON_NODE_DIR";
/// The supervisor's state file, in its state folder.
pub use ragon_supervisor::sidecar_run::STATE as STATE_FILE;
/// How long an on-demand sidecar may take to run after its start request.
pub const START_WAIT: Duration = Duration::from_secs(90);
/// How often the state file is read while a start is awaited.
const POLL: Duration = Duration::from_millis(250);

/// The folders of the supervisor that started this server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Supervisor {
    /// `RAGON_NODE_DIR`, with a data folder for each sidecar.
    pub node_dir: PathBuf,
    /// Its state folder, with [`STATE_FILE`]; one service of several in `node_dir` has its own. None when
    /// it is not known which is its: no sidecar is reached then.
    pub state_dir: Option<PathBuf>,
}

/// One sidecar as the supervisor reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sidecar {
    pub id: String,
    pub port: u16,
    pub state: String,
}

impl Sidecar {
    /// Whether the supervisor reports it up (I2's `state`: `running` or `stopped`).
    pub fn running(&self) -> bool {
        self.state == "running"
    }

    /// `127.0.0.1:<port>`.
    pub fn addr(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }
}

/// The node dir this server was started under, when a supervisor started it.
pub fn node_dir_from(value: Option<std::ffi::OsString>) -> Option<PathBuf> {
    value.filter(|dir| !dir.is_empty()).map(PathBuf::from)
}

/// The sidecars in the state file of `state_dir`: a list of entries, `{"sidecars": [...]}`, or an object keyed by
/// id. An unreadable file is no sidecars; an entry without an id or a port is skipped.
pub fn read(state_dir: &Path) -> Vec<Sidecar> {
    let Some(value) = std::fs::read_to_string(state_dir.join(STATE_FILE)).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()) else {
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

/// Sidecar `id` as the supervisor reports it now.
pub fn find(state_dir: &Path, id: &str) -> Option<Sidecar> {
    read(state_dir).into_iter().find(|sidecar| sidecar.id == id)
}

/// The image service's store on a supervised node: I2's data folder `<node dir>\image-search\`,
/// whose `images` folder is its Linux store's last folder. A fixed path, whether or not it runs.
pub fn images_dir(node_dir: &Path) -> PathBuf {
    node_dir.join("image-search").join("images")
}

/// The forge's base URL on a supervised node, from the state file now. Empty unless the
/// supervisor reports the forge running: with no record, stopped, failed or a port conflict (its
/// port may then be another program's) forge.rs refuses, and no sign-in or request goes anywhere.
pub fn forge_url(state_dir: &Path) -> String {
    find(state_dir, "forge").filter(Sidecar::running).map(|sidecar| format!("http://{}", sidecar.addr())).unwrap_or_default()
}

/// The owner's forge password on a supervised node: the native forge's own private credential,
/// `secrets\owner-password` in its data folder `<node dir>\forge\` (I2; ragon-forge's
/// `Paths::secrets` and `ensure_accounts`), not the per-user Linux file under `.config`.
pub fn forge_password_file(node_dir: &Path) -> PathBuf {
    node_dir.join("forge").join("secrets").join("owner-password")
}

/// The command that asks the supervisor of `state_dir` to start an on-demand sidecar (rel11-w-shared's D1).
pub fn start_command(ragon: &Path, state_dir: &Path, id: &str) -> (PathBuf, Vec<OsString>) {
    (ragon.to_path_buf(), vec!["server".into(), "sidecar".into(), "start".into(), id.into(), "--state-dir".into(), state_dir.into()])
}

/// The address of sidecar `id` once the supervisor reports it running: at once when it already
/// is; otherwise after asking for it and reading the state file until it says running, at most
/// `wait`, and at the port the state names then. None when the request is refused or it does not
/// run in time: the caller sends nothing.
pub async fn running_addr(ragon: &Path, state_dir: &Path, id: &str, wait: Duration) -> Option<String> {
    if let Some(sidecar) = find(state_dir, id).filter(Sidecar::running) {
        return Some(sidecar.addr());
    }
    let (program, args) = start_command(ragon, state_dir, id);
    let asked = tokio::process::Command::from(ragon_safegit::programs::given(program).ok()?.into_program().ok()?)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .is_ok_and(|status| status.success());
    if !asked {
        return None;
    }
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        if let Some(sidecar) = find(state_dir, id).filter(Sidecar::running) {
            return Some(sidecar.addr());
        }
        if tokio::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(POLL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-node-sidecars-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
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
    fn the_routes_follow_the_state_file_at_each_read() {
        let dir = scratch("routes");
        assert_eq!(forge_url(&dir), "", "no state: no forge");
        assert_eq!(images_dir(&dir), dir.join("image-search").join("images"));
        let file = dir.join(STATE_FILE);
        std::fs::write(&file, r#"[{"id":"forge","port":3210,"state":"running"},{"id":"image-search","port":8768,"state":"running"}]"#).unwrap();
        assert_eq!(forge_url(&dir), "http://127.0.0.1:3210");
        // A port moved in the settings is followed at the next read, without a restart.
        std::fs::write(&file, r#"[{"id":"forge","port":3211,"state":"running"}]"#).unwrap();
        assert_eq!(forge_url(&dir), "http://127.0.0.1:3211");
        // Stopped, failed, starting or a port conflict: no forge, so nothing is sent to a port
        // another program may hold (rel11-rv3-x-webui finding 2).
        for state in [r#""state":"stopped""#, r#""state":"failed""#, r#""state":"starting""#, r#""state":"stopped","reason":"port 3211 is taken""#] {
            std::fs::write(&file, format!(r#"[{{"id":"forge","port":3211,{state}}}]"#)).unwrap();
            assert_eq!(forge_url(&dir), "", "{state}");
        }
    }

    #[test]
    fn an_on_demand_sidecar_is_asked_for_through_the_supervisor() {
        let (program, args) = start_command(Path::new("C:/Ragon/bin/ragon.exe"), Path::new("C:/ProgramData/Ragon/two"), "voice");
        assert_eq!(program, PathBuf::from("C:/Ragon/bin/ragon.exe"));
        assert_eq!(args, ["server", "sidecar", "start", "voice", "--state-dir", "C:/ProgramData/Ragon/two"]);
        assert_eq!(node_dir_from(None), None);
        assert_eq!(node_dir_from(Some("".into())), None);
        assert_eq!(node_dir_from(Some("C:/ProgramData/Ragon".into())), Some(PathBuf::from("C:/ProgramData/Ragon")));
    }

    /// A fake `ragon` that exits with `code` and, when `then` is given, writes it as the state file.
    #[cfg(unix)]
    fn fake_ragon(dir: &Path, code: i32, then: Option<&str>) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let fake = dir.join(format!("ragon-{code}-{}", then.map_or(0, str::len)));
        let write = then.map(|state| format!("printf '%s' '{state}' > '{}'\n", dir.join(STATE_FILE).display())).unwrap_or_default();
        std::fs::write(&fake, format!("#!/bin/sh\n[ \"$1\" = --probe ] && exit 0\necho \"$@\" >> '{}'\n{write}exit {code}\n", dir.join("asked").display())).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        // A script just written can fail to start (ETXTBSY) while another test thread forks with
        // its file still open: run it until it starts, so the test's own call is never that one.
        for _ in 0..100 {
            match std::process::Command::new(&fake).arg("--probe").status() {
                Err(err) if err.raw_os_error() == Some(26) => std::thread::sleep(Duration::from_millis(20)),
                _ => break,
            }
        }
        fake
    }

    #[tokio::test]
    async fn a_running_sidecar_is_used_without_asking() {
        let dir = scratch("running");
        std::fs::write(dir.join(STATE_FILE), r#"[{"id":"voice","port":8111,"state":"running"}]"#).unwrap();
        // No program at all: nothing is asked.
        assert_eq!(running_addr(&dir.join("no-ragon"), &dir, "voice", Duration::from_secs(1)).await.as_deref(), Some("127.0.0.1:8111"));
    }

    #[tokio::test]
    async fn a_stopped_sidecar_is_used_only_once_the_supervisor_says_running() {
        let dir = scratch("start");
        let file = dir.join(STATE_FILE);
        std::fs::write(&file, r#"[{"id":"voice","port":8111,"state":"stopped"}]"#).unwrap();
        // A program that does not exist: the request fails at once.
        assert_eq!(running_addr(&dir.join("no-ragon"), &dir, "voice", Duration::from_secs(1)).await, None);
        #[cfg(unix)]
        {
            // Its port accepts (another program holds it), the supervisor takes the request, but
            // the state stays stopped (the port is taken): never ready, nothing is sent.
            let squatter = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = squatter.local_addr().unwrap().port();
            std::fs::write(&file, format!(r#"[{{"id":"voice","port":{port},"state":"stopped","reason":"port taken"}}]"#)).unwrap();
            let accepts = fake_ragon(&dir, 0, None);
            assert_eq!(running_addr(&accepts, &dir, "voice", Duration::from_millis(700)).await, None);
            assert_eq!(std::fs::read_to_string(dir.join("asked")).unwrap(), format!("server sidecar start voice --state-dir {}\n", dir.display()));
            // The supervisor refuses: none.
            assert_eq!(running_addr(&fake_ragon(&dir, 1, None), &dir, "voice", Duration::from_secs(1)).await, None);
            // It runs, at the port the state names then (moved by the settings): that address.
            let starts = fake_ragon(&dir, 0, Some(r#"[{"id":"voice","port":8112,"state":"running"}]"#));
            assert_eq!(running_addr(&starts, &dir, "voice", Duration::from_secs(5)).await.as_deref(), Some("127.0.0.1:8112"));
        }
    }
}
