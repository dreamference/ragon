//! `ragon ide install` on an air-gapped computer (tracker #3225): the release extension is not
//! downloaded, and the offline `--vsix` form still installs.
//!
//! This test executable is its own `ragon`: called with `--ide-install` it runs the launcher's
//! `ragon ide …` (`ide_install::run_cli`). The case points the HTTPS proxy of that process at a
//! loopback listener, so a request toward GitHub shows as a `CONNECT` the listener received and no
//! request at all shows as an empty backlog; the editor's command-line tool is a script that logs
//! what it was asked to install. The control run at level `off` proves the listener sees the
//! request the refused run would have made.

#[cfg(test)]
#[allow(unused_extern_crates)]
extern crate ragon_test_home_macros;

#[path = "support/own_main.rs"]
mod own_main;

#[cfg(unix)]
fn main() {
    unix::main();
}

/// The editor's tool here is a shell script, so there is no case to run on Windows; the program
/// still has to build and answer `cargo test` there.
#[cfg(not(unix))]
fn main() {
    own_main::run(&[(
        "ide install at air gap on: skipped, the editor stand-in is a shell script",
        || {},
    )]);
}

#[cfg(unix)]
mod unix {
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::{Command, Output, Stdio};
    use std::time::Duration;

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.first().map(String::as_str) == Some("--ide-install") {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            std::process::exit(runtime.block_on(ragon_launcher::ide_install::run_cli(&args[1..])));
        }
        let tests: &[(&str, fn())] = &[
            (
                "at air gap on ide install downloads nothing and installs nothing",
                refuses_to_download,
            ),
            (
                "at air gap off the same command asks GitHub for the release",
                asks_github_when_off,
            ),
            (
                "at air gap on --vsix still installs the local package",
                vsix_still_installs,
            ),
        ];
        super::own_main::run(tests);
    }

    struct Case {
        root: tempfile::TempDir,
        proxy: TcpListener,
    }

    impl Case {
        fn new() -> Self {
            let root = tempfile::Builder::new()
                .prefix("ragon-ide-airgapped-")
                .tempdir()
                .unwrap();
            for dir in ["home", "run", "tmp", "bin"] {
                std::fs::create_dir_all(root.path().join(dir)).unwrap();
            }
            let proxy = TcpListener::bind("127.0.0.1:0").unwrap();
            proxy.set_nonblocking(true).unwrap();
            let case = Case { root, proxy };
            // An editor whose install tool logs its arguments.
            let tool = case.editor();
            std::fs::write(
                &tool,
                format!("#!/bin/sh\necho \"$@\" >> \"{}\"\n", case.log().display()),
            )
            .unwrap();
            std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
            case
        }

        fn editor(&self) -> PathBuf {
            self.root.path().join("bin/code")
        }

        fn log(&self) -> PathBuf {
            self.root.path().join("editor.log")
        }

        fn installed(&self) -> Vec<String> {
            std::fs::read_to_string(self.log())
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }

        fn run(&self, level: &str, args: &[&str]) -> Output {
            let home = self.root.path().join("home");
            let proxy = format!("http://{}", self.proxy.local_addr().unwrap());
            Command::new(std::env::current_exe().unwrap())
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &home)
                .env("CODEX_HOME", home.join(".ragon"))
                .env("XDG_CONFIG_HOME", home.join(".config"))
                .env("XDG_RUNTIME_DIR", self.root.path().join("run"))
                .env("TMPDIR", self.root.path().join("tmp"))
                .env("DREAMFERENCE_RAGON_AIRGAPPED", level)
                .env("HTTPS_PROXY", &proxy)
                .env("HTTP_PROXY", &proxy)
                .env("ALL_PROXY", &proxy)
                .current_dir(self.root.path())
                .arg("--ide-install")
                .args(["install", "--editor"])
                .arg(self.editor())
                .args(args)
                .stdin(Stdio::null())
                .output()
                .unwrap()
        }

        /// The first line of every connection the proxy was asked for since the run began.
        fn requests(&self) -> Vec<String> {
            let mut lines = Vec::new();
            while let Ok((stream, _)) = self.proxy.accept() {
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut line = String::new();
                let _ = BufReader::new(stream).read_line(&mut line);
                lines.push(line.trim().to_string());
            }
            lines
        }
    }

    fn text(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    fn refuses_to_download() {
        let case = Case::new();
        let out = case.run("on", &[]);
        let said = text(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            said.contains("airgapped is on") && said.contains("--vsix <file>"),
            "{said}"
        );
        assert_eq!(
            case.requests(),
            Vec::<String>::new(),
            "nothing was asked of the network"
        );
        assert!(case.installed().is_empty(), "no editor was run");
    }

    fn asks_github_when_off() {
        let case = Case::new();
        let out = case.run("off", &[]);
        let said = text(&out.stderr);
        // The loopback proxy answers nothing, so the download fails: the point is that it was tried.
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(said.contains("could not reach GitHub"), "{said}");
        let requests = case.requests();
        assert!(
            requests
                .iter()
                .any(|line| line.starts_with("CONNECT api.github.com:443")),
            "{requests:?}"
        );
        assert!(case.installed().is_empty());
    }

    fn vsix_still_installs() {
        let case = Case::new();
        let package = case.root.path().join("ragon.vsix");
        std::fs::write(&package, b"PK").unwrap();
        let out = case.run("on", &["--vsix", package.to_str().unwrap()]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        assert_eq!(case.requests(), Vec::<String>::new());
        let installed = case.installed();
        assert_eq!(installed.len(), 1, "{installed:?}");
        assert!(
            installed[0].starts_with("--install-extension ") && installed[0].contains("ragon.vsix"),
            "{installed:?}"
        );
    }
}
