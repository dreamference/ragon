//! What the programs take from the repository's own files: a run is the one its parent planned, a
//! stored commit is a full id, and a stored path names a file of the working tree. Driven through
//! the built `ragon-code` in a throwaway repository, with stand-ins for systemd and the indexer.

mod common;

use std::process::Stdio;

use ragon_code::changed::GitView;
use ragon_code::manifest::{GraphSnapshot, Manifest};

/// The index runs: only Linux makes them.
#[cfg(target_os = "linux")]
mod runs {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use ragon_code::index::host::{fake::FakeHost, Kind};
    use ragon_code::index::plan::{Plan, Run};
    use ragon_code::index::probe::{ModelState, Probe};
    use ragon_code::index::sandbox::Spec;
    use ragon_code::index::supervisor::{self, Outcome};
    use ragon_code::manifest::GraphSnapshot;

    use super::common;

    const NO_MODEL: &str = "http://127.0.0.1:9";

    fn script(path: &Path, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// A fixture whose `ragon-code` finds a systemd that only writes down what it was asked to start.
    struct Stage {
        f: common::Fixture,
        started: PathBuf,
        /// The files of the state directory that hold a plan while the run starts.
        plans: PathBuf,
    }

    impl Stage {
        fn new() -> Stage {
            let f = common::fixture();
            let stage = Stage {
                started: f.dir.path().join("started"),
                plans: f.dir.path().join("plans-seen"),
                f,
            };
            let bin = stage.f.dir.path().join("stand-ins");
            script(&bin.join("systemctl"), "exit 0");
            script(&bin.join("docker"), "exit 1");
            script(
                &bin.join("systemd-run"),
                &format!(
                    "grep -rl writable_outside_scratch '{}' > '{}'\nprintf '%s\\n' \"$@\" >> '{}'",
                    stage.f.repo.state_dir().display(),
                    stage.plans.display(),
                    stage.started.display()
                ),
            );
            script(
                &stage.f.dir.path().join("no-tools/codebase-memory-mcp"),
                "exit 0",
            );
            stage
        }

        fn command(&self, args: &[&str]) -> Command {
            let mut command = self.f.command(args);
            let bin = self.f.dir.path().join("stand-ins");
            command
                .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
                .env("DREAMFERENCE_VLLM_HOST", NO_MODEL);
            command
        }

        fn started(&self) -> String {
            std::fs::read_to_string(&self.started).unwrap_or_default()
        }

        /// A universal run's plan, as this stage's `ragon-code index` makes one.
        fn plan(&self) -> Plan {
            plan_in(self.f.dir.path())
        }

        /// `ragon-code supervise` with `plan` on its standard input.
        fn supervise(&self, plan: &Plan) -> std::process::Output {
            let mut child = self
                .command(&["supervise"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            let _ = std::io::Write::write_all(
                &mut child.stdin.take().unwrap(),
                &serde_json::to_vec(plan).unwrap(),
            );
            child.wait_with_output().unwrap()
        }
    }

    fn plan(root: &Path, spec: Spec) -> Plan {
        Plan {
            repo_root: root.to_path_buf(),
            main_root: root.to_path_buf(),
            state_dir: root.join(".dreamference"),
            vllm_host: NO_MODEL.into(),
            wait_idle_s: 0,
            runs: vec![Run {
                kind: Kind::Universal,
                indexer: "codebase-memory".into(),
                version: String::new(),
                root: String::new(),
                path_prefix: String::new(),
                spec,
                scip_output: None,
                converted: None,
                need: 0,
                ceiling: 1 << 30,
                unit: "ragon-index-test".into(),
            }],
        }
    }

    /// The background supervisor runs what `ragon-code index` planned, and no file of the state
    /// directory holds the plan.
    #[test]
    fn a_background_run_is_the_one_its_parent_planned() {
        let stage = Stage::new();
        let out = stage.command(&["index"]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(text.contains("indexing in the background"), "{text}");
        let deadline = Instant::now() + Duration::from_secs(30);
        while stage.started().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let started = stage.started();
        assert!(started.contains("index_repository"), "{started}");
        assert_eq!(
            std::fs::read_to_string(&stage.plans).unwrap(),
            "",
            "a file of the state directory held the plan"
        );
    }

    /// The supervisor takes its plan from its parent only: a file named on the command line is not
    /// read.
    #[test]
    fn supervise_reads_no_plan_file() {
        let stage = Stage::new();
        let path = stage.f.dir.path().join("plan.json");
        std::fs::write(&path, serde_json::to_vec(&stage.plan()).unwrap()).unwrap();
        let out = stage
            .command(&["supervise", path.to_str().unwrap()])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{out:?}");
        assert_eq!(stage.started(), "");
        assert!(path.exists());
    }

    fn plan_in(dir: &Path) -> Plan {
        let root = dir.join("repo");
        plan(
            &root,
            Spec {
                home: dir.join("home"),
                scratch: dir.join("scratch/run"),
                read_only: vec![root.clone()],
                writable_outside_scratch: vec![(dir.join("cbm-cache"), "graph store".into())],
                cwd: root.clone(),
                argv: vec!["index-once".into()],
                ..Spec::default()
            },
        )
    }

    type Change<'a> = &'a dyn Fn(&mut Spec) -> PathBuf;

    /// The changes that make a plan's sandbox write where no index run writes, with the writable
    /// path each adds.
    fn wider(dir: &Path) -> Vec<(&'static str, PathBuf, Plan)> {
        let outside = dir.join("outside");
        let cases: [(&str, Change); 5] = [
            ("a bind outside scratch", &|s| {
                s.writable.push(outside.clone());
                outside.clone()
            }),
            ("a second folder allowed outside scratch", &|s| {
                s.writable_outside_scratch
                    .push((outside.clone(), "store".into()));
                outside.clone()
            }),
            ("a scratch that holds the repository", &|s| {
                s.scratch = dir.to_path_buf();
                s.scratch.clone()
            }),
            ("a scratch that is the root", &|s| {
                s.scratch = "/".into();
                s.scratch.clone()
            }),
            ("a path with `..` in it", &|s| {
                let path = s.scratch.join("../../outside");
                s.writable.push(path.clone());
                path
            }),
        ];
        cases
            .into_iter()
            .map(|(name, change)| {
                let mut plan = plan_in(dir);
                let writable = change(&mut plan.runs[0].spec);
                (name, writable, plan)
            })
            .collect()
    }

    /// `ragon-code supervise` starts a run that writes its scratch and the graph store, and records a
    /// run that would write anywhere else as failed without starting it.
    #[test]
    fn supervise_starts_only_a_run_that_writes_scratch_and_the_graph_store() {
        let stage = Stage::new();
        let out = stage.supervise(&stage.plan());
        assert!(out.status.success(), "{out:?}");
        assert!(stage.started().contains("index-once"), "{out:?}");
        std::fs::remove_file(&stage.started).unwrap();
        for (name, writable, plan) in wider(stage.f.dir.path()) {
            let out = stage.supervise(&plan);
            assert!(out.status.success(), "{name}: {out:?}");
            assert_eq!(stage.started(), "", "{name}");
            let status = GraphSnapshot::load(&stage.f.repo.scip_dir())
                .unwrap()
                .status;
            assert_eq!(
                status,
                format!(
                    "failed: not started: its sandbox would have writable {}",
                    writable.display()
                ),
                "{name}"
            );
            assert!(!stage.f.dir.path().join("outside").exists(), "{name}");
        }
    }

    struct Idle;
    impl Probe for Idle {
        fn state(&self) -> ModelState {
            ModelState::Idle
        }
    }

    /// The same, asked of the supervisor itself in one isolated process: the unchanged plan runs,
    /// and each wider plan is refused for its writable path before the scope and before any folder
    /// is made.
    #[test]
    fn a_run_that_writes_elsewhere_gets_no_scope() {
        const STAGE_VAR: &str = "RAGON_CODE_TEST_STAGE_DIR";
        let Some(dir) = std::env::var_os(STAGE_VAR).map(PathBuf::from) else {
            let stage = Stage::new();
            let dir = stage.f.dir.path();
            let out = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "runs::a_run_that_writes_elsewhere_gets_no_scope",
                    "--nocapture",
                ])
                .current_dir(&stage.f.repo.root)
                .env(STAGE_VAR, dir)
                .env("HOME", &stage.f.home)
                .env("XDG_RUNTIME_DIR", dir.join("run"))
                .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
                .env("RAGON_CODE_TOOLS_DIR", dir.join("no-tools"))
                .env("RAGON_CODE_INDEXERS_DIR", dir.join("no-indexers"))
                .env("RAGON_CODE_SCRATCH_DIR", dir.join("scratch"))
                .env("CBM_CACHE_DIR", dir.join("cbm-cache"))
                .env_remove("DREAMFERENCE_CONFIG_PATH")
                .env_remove("CODEX_HOME")
                .env_remove("RAGON_CODE_STATE_DIR")
                .env_remove("RAGON_CODE_ROOT")
                .env_remove("XDG_STATE_HOME")
                .env_remove("XDG_CACHE_HOME")
                .env_remove("XDG_CONFIG_HOME")
                .output()
                .unwrap();
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(out.status.success(), "{text}");
            assert!(text.contains("1 passed"), "{text}");
            return;
        };

        let host = FakeHost::new(&dir, 100);
        let out = supervisor::execute(&plan_in(&dir), &host, &Idle, Duration::from_millis(1));
        assert_eq!(out, [(String::from("ragon-index-test"), Outcome::Ok)]);
        assert_eq!(host.started.lock().unwrap().len(), 1);
        std::fs::remove_dir_all(dir.join("scratch")).unwrap();

        for (name, writable, plan) in wider(&dir) {
            let host = FakeHost::new(&dir, 100);
            let out = supervisor::execute(&plan, &host, &Idle, Duration::from_millis(1));
            assert_eq!(
                out,
                [(
                    String::from("ragon-index-test"),
                    Outcome::Failed(format!(
                        "not started: its sandbox would have writable {}",
                        writable.display()
                    )),
                )],
                "{name}"
            );
            assert!(host.started.lock().unwrap().is_empty(), "{name}");
            assert!(!dir.join("scratch").exists(), "{name}");
            assert!(!dir.join("outside").exists(), "{name}");
        }
    }
}

/// Changes every `commit` of the fixture's index files to `commit`.
fn set_commits(f: &common::Fixture, commit: &str) {
    let scip = f.repo.scip_dir();
    for name in ["manifest.json", "graph.json"] {
        let path = scip.join(name);
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        if name == "graph.json" {
            value["commit"] = commit.into();
        } else {
            for (_, run) in value["runs"].as_object_mut().unwrap() {
                run["commit"] = commit.into();
            }
        }
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    }
}

/// The text `code_refs make_circle` answers over MCP.
fn refs_over_mcp(f: &common::Fixture) -> String {
    let mut child = f
        .command(&["mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(
        &mut child.stdin.take().unwrap(),
        b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"code_refs\",\"arguments\":{\"name\":\"make_circle\"}}}\n",
    )
    .unwrap();
    let out = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A stored commit counts only as a full id. Anything else is an unknown commit: the files are
/// checked by `stat`, and the answers stay.
#[test]
fn a_stored_commit_is_used_only_as_a_full_id() {
    let f = common::fixture();
    let head = common::git(&f.repo.root, &["rev-parse", "HEAD"]);
    // The index as the present release writes it.
    let (code, status) = f.run(&["status"]);
    assert_eq!(code, 0, "{status}");
    assert!(status.contains(&format!("@ {}", &head[..7])), "{status}");

    for stored in ["HEAD", &head[..12], &format!("{head}~0"), "é-é-é-é"] {
        set_commits(&f, stored);
        let (code, status) = f.run(&["status"]);
        assert_eq!(code, 0, "{stored}: {status}");
        assert!(
            status.contains("exact: scip-python:shapes: ok @ -"),
            "{stored}: {status}"
        );
        let (code, refs) = f.run(&["refs", "make_circle"]);
        assert_eq!(code, 0, "{stored}: {refs}");
        assert!(refs.contains("exact shapes/cli.py:9"), "{stored}: {refs}");
        let refs = refs_over_mcp(&f);
        assert!(refs.contains("exact shapes/cli.py:9"), "{stored}: {refs}");
    }
}

/// `GitView::diff` takes its commit as a revision, whatever it begins with.
#[test]
fn a_diff_takes_its_commit_as_a_revision() {
    let f = common::fixture();
    let mut view = GitView::with_included(&f.repo, Vec::new());
    assert!(view.diff("HEAD").is_some_and(|paths| paths.is_empty()));
    assert_eq!(view.diff("--cached"), None);
}

/// The two loaders on their own: full ids of both hash lengths stay, the rest of an entry stays
/// whatever its commit is.
#[test]
fn the_index_files_load_with_full_commit_ids_or_none() {
    let f = common::fixture();
    let scip = f.repo.scip_dir();
    let key = "scip-python:shapes";
    let store = Manifest::load(&scip).runs[key].store.clone();
    for (stored, full) in [
        ("0123456789abcdef0123456789abcdef01234567".to_string(), true),
        ("0123456789abcdef".repeat(4), true),
        ("0123456789abcdef0123456789abcdef0123456".to_string(), false),
        ("g".repeat(40), false),
        (String::new(), false),
    ] {
        set_commits(&f, &stored);
        let entry = Manifest::load(&scip).runs[key].clone();
        let graph = GraphSnapshot::load(&scip).unwrap();
        let want = full.then_some(stored);
        assert_eq!((entry.commit, graph.commit), (want.clone(), want));
        assert_eq!((entry.store, graph.status), (store.clone(), "ok".into()));
    }
}

/// A stored path that leaves the working tree names no file of the repository: it is neither
/// counted as changed nor searched.
#[test]
fn a_stored_path_outside_the_working_tree_is_left_out() {
    let f = common::fixture();
    let outside = f.dir.path().join("outside.py");
    std::fs::write(&outside, "make_circle()\n").unwrap();
    let scip = f.repo.scip_dir();
    let (_, before) = f.run(&["refs", "make_circle"]);
    let mut graph = GraphSnapshot::load(&scip).unwrap();
    graph.dirty_files = vec![
        "../outside.py".into(),
        "shapes/../../outside.py".into(),
        outside.to_string_lossy().into_owned(),
    ];
    graph.save(&scip).unwrap();
    let mut manifest = Manifest::load(&scip);
    for run in manifest.runs.values_mut() {
        run.dirty_files = graph.dirty_files.clone();
    }
    manifest.save(&scip).unwrap();
    let (code, refs) = f.run(&["refs", "make_circle"]);
    assert_eq!(code, 0, "{refs}");
    assert!(!refs.contains("outside.py"), "{refs}");
    assert_eq!(refs, before);
}
