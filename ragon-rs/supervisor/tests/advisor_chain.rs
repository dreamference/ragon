//! A Mac's answers about its stage of three (tracker #2961), against those of the Python node: both
//! run the `chain` of `ragon-rs/vectors/advisor/node-requests.json`. The process that is asked about is
//! this test: it holds the ports. On a Mac `ps` and `lsof` say so, elsewhere a table does.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use ragon_supervisor::advisor_chain::{Mac, PAIRING_KEY, PROGRAM, Processes, ROOT, socket_serves};
use ragon_supervisor::json::{self, Value};
use sha2::Digest as _;

const VECTORS: &str = include_str!("../../vectors/advisor/node-requests.json");

#[cfg(target_os = "macos")]
fn system(_: &[u16]) -> impl Processes + use<> {
    ragon_supervisor::advisor_chain::System
}

#[cfg(not(target_os = "macos"))]
fn system(ports: &[u16]) -> impl Processes + use<> {
    struct Table(Vec<u16>);
    impl Processes for Table {
        fn started(&self, pid: u32) -> Option<String> {
            (pid == std::process::id()).then(|| "Mon Dec 28 14:16:25 2026".to_string())
        }
        fn serves(&self, pid: u32, port: u16) -> bool {
            pid == std::process::id() && self.0.contains(&port)
        }
    }
    Table(ports.to_vec())
}

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Home {
        let home = std::env::temp_dir().join(format!("ragon-advisor-chain-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        for folder in [".ssh", "engine/bin"] {
            std::fs::create_dir_all(home.join(folder)).unwrap();
        }
        Home(home)
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Stage 0's front, whose model list says `state`; its port.
fn front(state: &str) -> u16 {
    let (listener, state) = (TcpListener::bind("127.0.0.1:0").unwrap(), state.to_string());
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for caller in listener.incoming().flatten() {
            let mut lines = BufReader::new(&caller).lines();
            let asked = lines.next().unwrap().unwrap();
            lines.find(|line| line.as_ref().unwrap().is_empty());
            let status = if asked.starts_with("GET /v1/models ") { "200 OK" } else { "404 Not Found" };
            let body = format!(r#"{{"data": [{{"id": "m", "state": "{state}"}}]}}"#);
            let _ = write!(&caller, "HTTP/1.0 {status}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        }
    });
    port
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn tag(key: &str) -> String {
    format!("{:x}", sha2::Sha256::digest(key.split(' ').nth(1).unwrap()))[..16].to_string()
}

/// This machine as a setup leaves it.
fn set_up(home: &Home, chain: &Value, case: &Value, stage: u64, started: &str) {
    let keys = chain.get("keys").unwrap().as_array().unwrap();
    let machines: Vec<String> = (0..3)
        .map(|each| {
            let key = if each as u64 == stage { "" } else { keys[each].as_str().unwrap() };
            format!(r#"{{"name": "mini-{each}", "node": "node-{each}", "key": "{key}"}}"#)
        })
        .collect();
    let [build, manifest, split] = ["build", "manifest", "split"].map(|name| text(chain, name));
    home.write(
        &format!("{ROOT}/state.json"),
        &format!(
            r#"{{"installed": true, "half": {stage}, "files": {{"w.safetensors": 3}}, "build": "{build}", "manifest": "{manifest}", "split": "{split}", "machines": [{}]}}"#,
            machines.join(", ")
        ),
    );
    let broken = text(case, "broken");
    home.write(&format!("{ROOT}/model/w.safetensors"), if broken == "model" { "w" } else { "www" });
    let other = if broken == "pid" { " earlier" } else { "" };
    home.write(&format!("{ROOT}/engine.pid"), &format!("{} {started}{other}", std::process::id()));
    let program = format!("engine/bin/{PROGRAM}");
    if broken != "missing" {
        home.write(&program, if broken == "program" { "another" } else { text(chain, "program") });
        #[cfg(unix)]
        {
            let mode = match broken {
                "mode" => 0o644,
                "others" => 0o641,
                _ => 0o755,
            };
            std::fs::set_permissions(home.0.join(program), std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        }
    }
}

#[cfg(unix)]
fn is_root() -> bool {
    unsafe extern "C" {
        fn getuid() -> u32;
    }
    // SAFETY: it takes nothing and cannot fail.
    unsafe { getuid() == 0 }
}

#[cfg(not(unix))]
fn is_root() -> bool {
    false
}

fn mac<'a>(home: &Path, port: u16, processes: &'a dyn Processes) -> Mac<'a> {
    Mac { link_port: port, front_port: port, processes, ..Mac::of(home, &home.join("engine")) }
}

#[test]
fn a_mac_answers_for_its_stage_as_the_python_node_does() {
    let vectors = json::parse(VECTORS).unwrap();
    let chain = vectors.get("chain").unwrap();
    let keys = chain.get("keys").unwrap().as_array().unwrap();
    for (count, case) in chain.get("cases").unwrap().as_array().unwrap().iter().enumerate() {
        let name = text(case, "name");
        if cfg!(windows) && ["mode", "others"].contains(&text(case, "broken")) {
            continue; // no such permission there
        }
        if text(case, "broken") == "others" && is_root() {
            eprintln!("skipped: {name}: root may start a file that any account may execute");
            continue;
        }
        let home = Home::new(&format!("case-{count}"));
        home.write(PAIRING_KEY, &format!("{} a comment\n", text(&vectors, "key")));
        let up = front(case.get("front").map_or("loading", |state| state.as_str().unwrap()));
        let down = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let port = if text(case, "broken") == "down" { down } else { up };
        let processes = system(&[up]);
        if let Some(stage) = case.get("stage").and_then(Value::as_u64) {
            set_up(&home, chain, case, stage, &processes.started(std::process::id()).unwrap());
        }
        let words: Vec<String> = case.get("request").unwrap().as_array().unwrap().iter().map(|word| word.as_str().unwrap().into()).collect();
        let asker = keys[case.get("asker").unwrap().as_u64().unwrap() as usize].as_str().unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = mac(&home.0, port, &processes).serve(&words, &tag(asker), &mut out, &mut err);
        assert_eq!((code, String::from_utf8(out).unwrap().as_str(), err.as_slice()), (Some(0), text(case, "stdout"), &b""[..]), "{name}");
    }
}

/// The probe, the key and what is no request at all are as on every other node.
#[test]
fn a_mac_answers_the_other_requests_as_every_node_does() {
    let vectors = json::parse(VECTORS).unwrap();
    let processes = system(&[]);
    for (count, case) in vectors.get("cases").unwrap().as_array().unwrap().iter().enumerate() {
        let home = Home::new(&format!("plain-{count}"));
        if case.get("no_key").is_none() {
            home.write(PAIRING_KEY, &format!("{} a comment\n", text(&vectors, "key")));
        }
        let words: Vec<String> = case.get("request").unwrap().as_array().unwrap().iter().map(|word| word.as_str().unwrap().into()).collect();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = mac(&home.0, 1, &processes).serve(&words, "0123456789abcdef", &mut out, &mut err);
        let name = text(case, "name");
        assert_eq!(code, case.get("exit").unwrap().as_f64().map(|code| code as i32), "{name}");
        assert_eq!(String::from_utf8(err).unwrap(), text(case, "stderr"), "{name}");
        match case.get("zeros").and_then(Value::as_u64) {
            Some(size) => assert!(out.len() as u64 == size && out.iter().all(|byte| *byte == 0), "{name}"),
            None => assert_eq!(String::from_utf8(out).unwrap(), text(case, "stdout"), "{name}"),
        }
    }
}

#[test]
fn only_a_socket_of_the_local_port_serves() {
    for (said, serves) in [
        ("p1\nf3\nn127.0.0.1:7611\nTST=LISTEN\n", true),
        ("p1\nf3\nn*:7611\nTST=LISTEN\n", true),
        ("p1\nf4\nn10.0.0.1:7611->10.0.0.2:50000\nTST=ESTABLISHED\n", true),
        ("p1\nf4\nn10.0.0.1:50000->10.0.0.2:7611\nTST=ESTABLISHED\n", false),
        ("p1\nf4\nn10.0.0.1:7611->10.0.0.2:50000\nTST=CLOSE_WAIT\n", false),
        ("p1\nf3\nn*:17611\nTST=LISTEN\n", false),
        ("", false),
    ] {
        assert_eq!(socket_serves(said, 7611), serves, "{said}");
    }
}
