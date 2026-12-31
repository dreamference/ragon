//! An update of a Mac node with a daemon that really runs (src/mac_node_update.rs): the real `swap`
//! and the real `CommandHost` against compiled programs, on macOS in launcher-macos.yml and on any
//! other Unix. The unit tests beside `swap` use shell scripts that only log their calls.
//!
//! This test executable is copied in as both programs. As `bin/ragon server ...` it starts, asks and
//! stops the daemon; as `engine-<version>/bin/ragon-serve` it is the daemon, a process of its own that
//! answers on a loopback port with the version its folder names. Called any other way it runs the tests.

#[cfg(test)]
#[allow(unused_extern_crates)]
extern crate ragon_test_home_macros;

#[cfg(unix)]
#[path = "support/own_main.rs"]
mod own_main;

#[cfg(not(unix))]
fn main() {}

#[cfg(unix)]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("server") => std::process::exit(unix::fake_ragon(&args[1..])),
        Some("fake-daemon") => unix::fake_daemon(),
        _ => unix::run_tests(),
    }
}

#[cfg(unix)]
mod unix {
    use ragon_launcher::mac_node_update::{CommandHost, MacNode, Outcome, node_at, swap};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const OLD: &str = "0.9.10";
    const NEW: &str = "0.9.11";

    pub fn run_tests() {
        let tests: &[(&str, fn())] = &[
            ("a healthy update leaves the new daemon running", healthy_update),
            ("a new daemon that is not healthy is replaced by the old one", unhealthy_update),
            ("a new daemon that does not stay up is replaced by the old one", crashing_update),
        ];
        super::own_main::run(tests);
    }

    // ---- the fake programs ---------------------------------------------------------------------

    /// The folder that has this program in its `bin`: the node's prefix for `ragon`, its engine for the daemon.
    fn own_folder() -> PathBuf {
        std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().to_path_buf()
    }

    pub fn fake_ragon(args: &[String]) -> i32 {
        let prefix = own_folder();
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        match words.as_slice() {
            ["job", "list"] => {
                println!("[]");
                0
            }
            ["start", "--wait", seconds] => {
                let _ = std::fs::remove_file(prefix.join("port"));
                Command::new(prefix.join("engine/bin/ragon-serve"))
                    .arg("fake-daemon")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                let healthy = || ask(&prefix, "health").is_some_and(|reply| reply == "ok");
                i32::from(!within(Duration::from_secs(seconds.parse().unwrap()), healthy))
            }
            ["status"] => {
                let reply = ask(&prefix, "health").unwrap_or_else(|| "not running".into());
                println!("{reply}");
                if let Ok(port) = std::fs::read_to_string(prefix.join("port")) {
                    println!("url: http://127.0.0.1:{port}/v1/models");
                }
                i32::from(reply != "ok")
            }
            ["stop"] => {
                ask(&prefix, "stop");
                i32::from(!within(Duration::from_secs(10), || ask(&prefix, "health").is_none()))
            }
            _ => {
                eprintln!("unknown server command: {}", args.join(" "));
                2
            }
        }
    }

    pub fn fake_daemon() {
        let folder = own_folder();
        if folder.join("crashes").exists() {
            std::process::exit(1);
        }
        let version = std::fs::read_to_string(folder.join("version")).unwrap();
        let health = if folder.join("unhealthy").exists() { "the model did not load" } else { "ok" };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        let prefix = folder.parent().unwrap();
        std::fs::write(prefix.join("port.new"), port).unwrap();
        std::fs::rename(prefix.join("port.new"), prefix.join("port")).unwrap();
        // A test that fails leaves no daemon behind for long.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(120));
            std::process::exit(1);
        });
        for mut stream in listener.incoming().flatten() {
            let mut word = String::new();
            let mut listener = BufReader::new(&mut stream);
            let _ = listener.read_line(&mut word);
            if word.starts_with("GET ") || word.starts_with("POST ") {
                answer_canary(listener, word);
                continue;
            }
            let _ = match word.as_str() {
                "health" => stream.write_all(health.as_bytes()),
                "version" => stream.write_all(version.as_bytes()),
                "stop" => std::process::exit(0),
                _ => Ok(()),
            };
        }
    }

    fn answer_canary(mut reader: BufReader<&mut TcpStream>, request: String) {
        let mut line = String::new();
        let mut length = 0;
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length: ") {
                length = value.trim().parse().unwrap();
            }
        }
        reader.read_exact(&mut vec![0; length]).unwrap();
        let body = if request.starts_with("GET /v1/models ") {
            r#"{"data":[{"id":"fixture"}]}"#
        } else {
            concat!(
                "data: ",
                r#"{"type":"response.completed","response":{"output":[{"type":"function_call","name":"get_weather","call_id":"c1","arguments":"{\"city\":\"Paris\"}"}]}}"#,
                "\n\n"
            )
        };
        write!(reader.get_mut(), "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }

    /// One word to the running daemon and its answer; `None` when none runs.
    fn ask(prefix: &Path, word: &str) -> Option<String> {
        let port: u16 = std::fs::read_to_string(prefix.join("port")).ok()?.parse().ok()?;
        let mut stream = TcpStream::connect(("127.0.0.1", port)).ok()?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        stream.write_all(word.as_bytes()).ok()?;
        stream.shutdown(std::net::Shutdown::Write).ok()?;
        let mut reply = String::new();
        stream.read_to_string(&mut reply).ok()?;
        Some(reply)
    }

    fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while !done() {
            if start.elapsed() > limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }

    // ---- the tests -----------------------------------------------------------------------------

    /// A copy of this program. Copied, never changed: macOS kills a program whose signature broke.
    fn program(path: &Path) -> u64 {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), path).unwrap();
        std::fs::metadata(path).unwrap().ino()
    }

    fn engine(folder: &Path, version: &str) {
        program(&folder.join("bin/ragon-serve"));
        std::fs::write(folder.join("version"), version).unwrap();
    }

    struct Test {
        _root: tempfile::TempDir,
        node: MacNode,
        old_ragon: u64,
        new_ragon: u64,
    }

    /// The old version installed and running, the new one staged; `flaw` marks the new engine.
    fn installed(flaw: Option<&str>) -> Test {
        let root = tempfile::tempdir().unwrap();
        let prefix = root.path().canonicalize().unwrap();
        let old_ragon = program(&prefix.join("bin/ragon"));
        engine(&prefix.join(format!("engine-{OLD}")), OLD);
        std::os::unix::fs::symlink(format!("engine-{OLD}"), prefix.join("engine")).unwrap();
        let node = node_at(&prefix).unwrap();
        assert_eq!(node.version, OLD);
        let new_ragon = program(&node.staged_ragon());
        engine(&node.staged_engine(NEW), NEW);
        if let Some(flaw) = flaw {
            std::fs::write(node.staged_engine(NEW).join(flaw), "").unwrap();
        }
        assert_eq!(fake_start(&node), Some(0));
        assert_eq!(ask(&prefix, "version").as_deref(), Some(OLD));
        Test { _root: root, node, old_ragon, new_ragon }
    }

    fn fake_start(node: &MacNode) -> Option<i32> {
        Command::new(node.ragon()).args(["server", "start", "--wait", "30"]).status().unwrap().code()
    }

    impl Test {
        fn update(&self, wait_s: u64) -> Outcome {
            swap(&self.node, &CommandHost { node: &self.node, wait_s }, NEW).unwrap()
        }

        /// The daemon that answers is `version`, and so are both installed programs.
        fn assert_runs(&self, version: &str, ragon: u64) {
            assert_eq!(ask(&self.node.prefix, "health").as_deref(), Some("ok"));
            assert_eq!(ask(&self.node.prefix, "version").as_deref(), Some(version));
            let link = std::fs::read_link(self.node.engine_link()).unwrap();
            assert_eq!(link, Path::new(&format!("engine-{version}")));
            assert_eq!(std::fs::metadata(self.node.ragon()).unwrap().ino(), ragon);
        }
    }

    impl Drop for Test {
        fn drop(&mut self) {
            ask(&self.node.prefix, "stop");
        }
    }

    fn healthy_update() {
        let test = installed(None);
        assert_eq!(test.update(30), Outcome::Updated);
        test.assert_runs(NEW, test.new_ragon);
        assert_eq!(std::fs::metadata(test.node.previous_ragon()).unwrap().ino(), test.old_ragon);
        assert!(test.node.engine_dir(OLD).join("bin/ragon-serve").is_file());
    }

    fn unhealthy_update() {
        rolls_back("unhealthy", "the model did not load");
    }

    fn crashing_update() {
        rolls_back("crashes", "not running");
    }

    fn rolls_back(flaw: &str, reported: &str) {
        let test = installed(Some(flaw));
        match test.update(2) {
            Outcome::RolledBack { reason, restarted } => {
                assert!(restarted, "{reason}");
                assert!(reason.contains(reported), "{reason}");
            }
            other => panic!("expected a rollback, got {other:?}"),
        }
        test.assert_runs(OLD, test.old_ragon);
        assert!(!test.node.engine_dir(NEW).exists());
        assert!(!test.node.previous_ragon().exists());
    }
}
