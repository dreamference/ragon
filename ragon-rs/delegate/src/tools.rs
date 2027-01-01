//! The exact tools beside `lookup`, all with no model: `run_test`, `git_log` and `diff_stat`
//! (`specs/DREAMFERENCE_RAGON_CLAUDE_PLUGIN.md` §4.2).
//!
//! Same discipline as `lookup`: a closed list (the runners; the three fixed git invocations), every
//! argument validated before a process starts, a timeout, bounded output, and a read-back where
//! one is possible (the file's line count for a `git_log` range, the repository's own `git status`
//! for `diff_stat`). Nothing here writes to the repository.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::exec::{
    NumStat, RunSpec, Runner, Submodules, check_relative, git, linked_worktree, parse_numstat,
    repo_root, sandbox_check, sandbox_env, sandboxed, status_entries, tail_of, venv_tool,
};
use crate::paths::{at, place, place_from, read_text};

/// The closed list of test runners.
pub const TEST_RUNNERS: &[&str] = &["pytest", "cargo", "npm"];
/// Default and maximum seconds a test may run.
pub const DEFAULT_TEST_TIMEOUT_S: u64 = 600;
pub const MAX_TEST_TIMEOUT_S: u64 = 1_800;
/// Default and maximum output lines returned.
pub const DEFAULT_TAIL_LINES: usize = 40;
pub const MAX_TAIL_LINES: usize = 120;
/// Characters of output returned at most (about 1,500 tokens).
pub const MAX_TAIL_CHARS: usize = 6_000;
/// `git_log` commits, default and maximum.
pub const DEFAULT_LOG_LIMIT: usize = 10;
pub const MAX_LOG_LIMIT: usize = 30;
/// `diff_stat` files listed at most.
pub const MAX_STAT_FILES: usize = 100;
const MAX_TARGET_CHARS: usize = 300;

// ---------------------------------------------------------------------------------------------
// run_test
// ---------------------------------------------------------------------------------------------

/// A `run_test` call: one named test in a linked worktree.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunTestRequest {
    /// One of [`TEST_RUNNERS`].
    pub runner: String,
    /// pytest: a node id (`tests/test_x.py::test_y`); cargo: a test name filter; npm: a test pattern.
    pub target: String,
    /// The linked worktree to run in.
    pub worktree: String,
    /// A folder inside the worktree to run from (a crate, a package), relative.
    #[serde(default)]
    pub cwd: Option<String>,
    /// cargo only: `-p <package>`.
    #[serde(default)]
    pub package: Option<String>,
    #[serde(default)]
    pub timeout_s: Option<u64>,
    /// Output lines returned (default 40, at most 120).
    #[serde(default)]
    pub lines: Option<usize>,
}

/// The result of a test run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunTestResult {
    pub runner: String,
    pub target: String,
    pub passed: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub seconds: u64,
    /// The runner's own summary line, when one was found in the output.
    pub summary: String,
    pub tail: String,
    pub truncated: bool,
}

/// A test target: one token of path, name and node-id characters, never a flag.
pub fn check_target(target: &str, what: &str) -> Result<(), String> {
    let ok = !target.is_empty()
        && target.len() <= MAX_TARGET_CHARS
        && !target.starts_with('-')
        && target.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | ':' | '[' | ']' | '-' | ',' | '=' | '+' | '@')
        });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid {what}: one token of letters, digits and _ . / : [ ] - , = + @, not starting with `-`"
        ))
    }
}

/// The names of the file or folder a test target names, relative to the worktree, for a runner
/// that starts in `folder` of it: what stands before the `::` of a pytest node id, an npm
/// pattern that is a path. Empty for a cargo filter or a bare npm pattern. Refused: a path that
/// leaves the worktree, leads into `.git` or lies in a submodule.
pub fn test_file(
    worktree: &Path,
    runner: &str,
    target: &str,
    folder: &str,
) -> Result<Vec<String>, String> {
    let mut paths = Vec::new();
    match runner {
        "pytest" => {
            // pytest takes `@file` for a list of arguments.
            if target.starts_with('@') {
                return Err("target may not start with `@`".to_string());
            }
            let file = target.split("::").next().unwrap_or("");
            // It ends the path at a parameter's `[` too.
            paths.extend([file, file.split('[').next().unwrap_or("")]);
        }
        "npm" if target.contains(['/', '.']) => {
            // `a.test.ts:12` names a line.
            let mut file = target;
            while let Some((path, line)) = file.rsplit_once(':')
                && line.parse::<u32>().is_ok()
            {
                file = path;
            }
            paths.push(file);
        }
        _ => {}
    }
    paths.retain(|path| !path.is_empty());
    let mut names: Vec<String> = Vec::new();
    if paths.is_empty() {
        return Ok(names);
    }
    let submodules = Submodules::of(worktree)?;
    for path in paths {
        let file = place_from(worktree, folder, path, "target")?;
        if let Some(sub) = submodules.holding(&file) {
            return Err(format!(
                "target is inside the submodule {sub}; tests never run in a submodule"
            ));
        }
        for name in file.names() {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
    }
    Ok(names)
}

/// A test command, ready to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestCommand {
    pub argv: Vec<String>,
    /// The folder it starts in.
    pub dir: PathBuf,
    pub worktree: PathBuf,
    /// The names of the file it runs ([`test_file`]).
    pub file: Vec<String>,
}

/// Validates a request and builds the command and its folder.
pub fn test_command(req: &RunTestRequest) -> Result<TestCommand, String> {
    if !TEST_RUNNERS.contains(&req.runner.as_str()) {
        return Err(format!(
            "unknown runner {:?}; the closed list is {}",
            req.runner,
            TEST_RUNNERS.join(", ")
        ));
    }
    check_target(&req.target, "target")?;
    let worktree = linked_worktree(&req.worktree)?;
    let mut dir = worktree.clone();
    let mut folder = String::new();
    if let Some(cwd) = &req.cwd {
        let place = place(&worktree, cwd, "cwd")?;
        dir = at(&worktree, place.path())
            .canonicalize()
            .map_err(|e| format!("cwd {cwd} is not readable: {e}"))?;
        if !dir.starts_with(&worktree) || !dir.is_dir() {
            return Err("cwd must be a folder inside the worktree".to_string());
        }
        if let Some(sub) = Submodules::of(&worktree)?.holding(&place) {
            return Err(format!("cwd is inside the submodule {sub}; tests never run in a submodule"));
        }
        folder = place.path().to_string();
    }
    if req.package.is_some() && req.runner != "cargo" {
        return Err("`package` applies to cargo only".to_string());
    }
    let file = test_file(&worktree, &req.runner, &req.target, &folder)?;
    let mut argv: Vec<String> = match req.runner.as_str() {
        "pytest" => vec![
            venv_tool(&worktree, "python"),
            "-m".into(),
            "pytest".into(),
            req.target.clone(),
            "-q".into(),
            "-x".into(),
            "--no-header".into(),
            "-p".into(),
            "no:cacheprovider".into(),
        ],
        "cargo" => {
            let mut v = vec!["cargo".to_string(), "test".to_string()];
            if let Some(p) = &req.package {
                check_target(p, "package")?;
                v.push("-p".into());
                v.push(p.clone());
            }
            v.push(req.target.clone());
            v
        }
        _ => vec!["npm".into(), "test".into(), "--".into(), req.target.clone()],
    };
    argv.shrink_to_fit();
    Ok(TestCommand {
        argv,
        dir,
        worktree,
        file,
    })
}

/// The runner's own summary line in an output, if any.
fn summary_line(output: &str) -> String {
    output
        .lines()
        .rev()
        .find(|l| {
            let low = l.to_ascii_lowercase();
            (low.contains("passed") || low.contains("failed") || low.contains("test result") || low.contains("error"))
                && l.chars().count() < 200
        })
        .map(|l| l.trim().to_string())
        .unwrap_or_default()
}

/// Runs one test with a timeout and returns a bounded tail. The test runs inside `ragon sandbox`
/// (`ragon_bin`): a worktree's tests, `conftest.py` and build scripts are code the model may have
/// written. `Err` when the sandbox does not start; the test then never runs.
pub fn run_test(
    req: &RunTestRequest,
    runner: &dyn Runner,
    ragon_bin: &str,
) -> Result<RunTestResult, String> {
    run_test_in(req, runner, ragon_bin, false)
}

/// [`run_test`]; `disposable` when the worktree is a copy made for this one run.
pub(crate) fn run_test_in(
    req: &RunTestRequest,
    runner: &dyn Runner,
    ragon_bin: &str,
    disposable: bool,
) -> Result<RunTestResult, String> {
    let TestCommand {
        argv,
        dir,
        worktree,
        ..
    } = test_command(req)?;
    let timeout = req
        .timeout_s
        .unwrap_or(DEFAULT_TEST_TIMEOUT_S)
        .clamp(1, MAX_TEST_TIMEOUT_S);
    let lines = req
        .lines
        .unwrap_or(DEFAULT_TAIL_LINES)
        .clamp(1, MAX_TAIL_LINES);
    sandbox_check(runner, ragon_bin, &worktree)?;
    let spec = RunSpec {
        argv: sandboxed(ragon_bin, &worktree, &dir, &argv)?,
        cwd: worktree,
        env: sandbox_env(),
        stdin: None,
        timeout_s: timeout,
        batch: true,
        disposable,
    };
    let out = runner.run(&spec)?;
    let succeeded = out.exit == Some(0) && !out.timed_out;
    // Cargo exits successfully even when its filter matches nothing. Check every
    // test binary's summary since the last binary may run zero tests.
    let cargo_without_tests = succeeded
        && req.runner == "cargo"
        && !out.output.lines().any(|line| {
            line.trim()
                .strip_prefix("test result: ok. ")
                .and_then(|result| result.split_once(" passed;"))
                .and_then(|(count, _)| count.parse::<usize>().ok())
                .is_some_and(|count| count > 0)
        });
    let (tail, truncated) = tail_of(&out.output, lines, MAX_TAIL_CHARS);
    Ok(RunTestResult {
        runner: req.runner.clone(),
        target: req.target.clone(),
        passed: succeeded && !cargo_without_tests,
        exit_code: out.exit,
        timed_out: out.timed_out,
        seconds: out.elapsed_s,
        summary: if cargo_without_tests {
            "cargo ran zero tests".into()
        } else {
            summary_line(&out.output)
        },
        tail,
        truncated,
    })
}

// ---------------------------------------------------------------------------------------------
// git_log
// ---------------------------------------------------------------------------------------------

/// A `git_log` call: the history of a file, or of a line range in it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitLogRequest {
    /// The file, relative to the repository.
    pub path: String,
    /// First line of the range (with `end`): the history of those lines only.
    #[serde(default)]
    pub start: Option<usize>,
    #[serde(default)]
    pub end: Option<usize>,
    /// The repository or worktree root (default: the current directory).
    #[serde(default)]
    pub repo: Option<String>,
    /// Commits to return (default 10, at most 30).
    #[serde(default)]
    pub limit: Option<usize>,
}

/// One commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Commit {
    pub hash: String,
    pub author: String,
    pub date: String,
    pub subject: String,
}

/// The history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitLogResult {
    pub path: String,
    pub range: Option<(usize, usize)>,
    pub commits: Vec<Commit>,
    /// Rows that were not a commit (a malformed hash).
    pub dropped: usize,
    pub truncated: bool,
    pub notes: Vec<String>,
}

fn is_hash(s: &str) -> bool {
    s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// Parses `--format=%H%x1f%an%x1f%aI%x1f%s` rows (`-L` output carries only these with `-s`).
pub fn parse_log(raw: &str) -> (Vec<Commit>, usize) {
    let mut commits = Vec::new();
    let mut dropped = 0;
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let parts: Vec<&str> = line.splitn(4, '\u{1f}').collect();
        if parts.len() == 4 && is_hash(parts[0]) {
            commits.push(Commit {
                hash: parts[0].to_string(),
                author: parts[1].chars().take(80).collect(),
                date: parts[2].to_string(),
                subject: parts[3].chars().take(200).collect(),
            });
        } else {
            dropped += 1;
        }
    }
    (commits, dropped)
}

/// Reads the history of a file or a line range.
pub fn git_log(req: &GitLogRequest, runner: &dyn Runner) -> Result<GitLogResult, String> {
    check_relative(&req.path, "path")?;
    if req.path.contains(['*', '?', '[', ':']) {
        return Err("`path` is one file, with no glob and no `:`".to_string());
    }
    let repo = repo_root(&req.repo.clone().unwrap_or_else(|| ".".to_string()))?;
    let range = match (req.start, req.end) {
        (None, None) => None,
        (Some(s), Some(e)) if s >= 1 && e >= s => Some((s, e)),
        _ => return Err("`start` and `end` go together, 1 <= start <= end".to_string()),
    };
    let mut notes = Vec::new();
    if let Some((s, e)) = range {
        // Read-back: the range must exist in the file as it is now.
        let full = at(&repo, place(&repo, &req.path, "path")?.path());
        let text = read_text(&full).map_err(|er| format!("{}: {er}", req.path))?;
        let lines = text
            .ok_or_else(|| format!("{}: no such file", req.path))?
            .lines()
            .count();
        if e > lines {
            return Err(format!("{} has {lines} lines; the range {s}-{e} is past the end", req.path));
        }
    }
    let limit = req.limit.unwrap_or(DEFAULT_LOG_LIMIT).clamp(1, MAX_LOG_LIMIT);
    let n = (limit + 1).to_string();
    let format = "--format=%H%x1f%an%x1f%aI%x1f%s";
    let raw = match range {
        None => git(runner, &repo, &["log", "--no-color", "-n", &n, format, "--", &req.path])?,
        Some((s, e)) => {
            let spec = format!("-L{s},{e}:{}", req.path);
            git(runner, &repo, &["log", "--no-color", "-s", "-n", &n, format, &spec])?
        }
    };
    let (mut commits, dropped) = parse_log(&raw);
    let truncated = commits.len() > limit;
    commits.truncate(limit);
    if commits.is_empty() {
        notes.push("no commit touches this path (or range) in the history of HEAD".to_string());
    }
    Ok(GitLogResult { path: req.path.clone(), range, commits, dropped, truncated, notes })
}

// ---------------------------------------------------------------------------------------------
// diff_stat
// ---------------------------------------------------------------------------------------------

/// A `diff_stat` call.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiffStatRequest {
    /// The repository or worktree root (default: the current directory).
    #[serde(default)]
    pub repo: Option<String>,
}

/// One changed file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatFile {
    pub path: String,
    /// `M` modified, `A` added, `D` deleted, `R` renamed, `?` untracked.
    pub status: String,
    pub added: usize,
    pub deleted: usize,
    pub binary: bool,
}

/// The change summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffStatResult {
    pub branch: String,
    pub head: String,
    pub files: Vec<StatFile>,
    pub file_count: usize,
    pub added: usize,
    pub deleted: usize,
    pub untracked: usize,
    pub truncated: bool,
}

/// Summarises the working tree against HEAD: tracked changes with their line counts, untracked
/// files by name. Untracked files are not counted in `added`/`deleted`.
pub fn diff_stat(req: &DiffStatRequest, runner: &dyn Runner) -> Result<DiffStatResult, String> {
    let repo = repo_root(&req.repo.clone().unwrap_or_else(|| ".".to_string()))?;
    stat_of(&repo, runner)
}

pub(crate) fn stat_of(repo: &Path, runner: &dyn Runner) -> Result<DiffStatResult, String> {
    let entries = status_entries(runner, repo)?;
    let numstat: Vec<NumStat> = match git(runner, repo, &["diff", "--numstat", "--no-renames", "HEAD"]) {
        Ok(raw) => parse_numstat(&raw),
        // A repository with no commit yet has no HEAD to compare to.
        Err(_) => Vec::new(),
    };
    let mut files: Vec<StatFile> = Vec::new();
    for e in &entries {
        let stat = numstat.iter().find(|n| n.path == e.path);
        files.push(StatFile {
            path: e.path.clone(),
            status: e.code.to_string(),
            added: stat.map(|s| s.added).unwrap_or(0),
            deleted: stat.map(|s| s.deleted).unwrap_or(0),
            binary: stat.map(|s| s.binary).unwrap_or(false),
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let (added, deleted) = files.iter().fold((0, 0), |(a, d), f| (a + f.added, d + f.deleted));
    let untracked = files.iter().filter(|f| f.status == "?").count();
    let file_count = files.len();
    let truncated = file_count > MAX_STAT_FILES;
    files.truncate(MAX_STAT_FILES);
    let branch = git(runner, repo, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default().trim().to_string();
    let head = git(runner, repo, &["rev-parse", "--short", "HEAD"]).unwrap_or_default().trim().to_string();
    Ok(DiffStatResult { branch, head, files, file_count, added, deleted, untracked, truncated })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::exec::RunOutput;
    use std::cell::RefCell;

    /// Answers each command from a table keyed on a fragment of its joined argv.
    pub(crate) struct Script {
        pub rules: Vec<(&'static str, i32, String)>,
        pub seen: RefCell<Vec<(Vec<String>, PathBuf, bool)>>,
    }

    impl Script {
        pub fn new(rules: Vec<(&'static str, i32, String)>) -> Self {
            Self { rules, seen: RefCell::new(vec![]) }
        }
    }

    impl Runner for Script {
        fn run(&self, spec: &RunSpec) -> Result<RunOutput, String> {
            let argv = ragon_safegit::plain_argv(&spec.argv);
            self.seen.borrow_mut().push((argv.clone(), spec.cwd.clone(), spec.batch));
            let joined = argv.join(" ");
            for (frag, code, out) in &self.rules {
                if joined.contains(frag) {
                    return Ok(RunOutput { exit: Some(*code), output: out.clone(), timed_out: false, elapsed_s: 1 });
                }
            }
            Err(format!("unexpected command: {joined}"))
        }
    }

    pub(crate) fn scratch_worktree(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ragon-tools-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("crate")).unwrap();
        own_git(&dir);
        std::fs::write(dir.join("f.txt"), "1\n2\n3\n").unwrap();
        dir
    }

    /// Makes `dir` the folder of a real repository whose `.git` is a file, as a linked worktree's.
    fn own_git(dir: &Path) {
        let git = dir.with_extension("git");
        let _ = std::fs::remove_dir_all(&git);
        let mut separate = std::ffi::OsString::from("--separate-git-dir=");
        separate.push(git.display().to_string().replace(r"\\?\", ""));
        let made = std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(separate)
            .current_dir(dir)
            .status()
            .unwrap();
        assert!(made.success() && dir.join(".git").is_file());
    }

    fn req(dir: &Path, runner: &str, target: &str) -> RunTestRequest {
        RunTestRequest {
            runner: runner.into(),
            target: target.into(),
            worktree: dir.display().to_string(),
            ..Default::default()
        }
    }

    /// How the check of the sandbox ends.
    pub(crate) const CHECK: &str = if cfg!(windows) { "cmd.exe /d /c exit 0" } else { "-- true" };

    /// The command inside a sandboxed argv and the folder it starts in; `None` when the argv is
    /// not `ragon sandbox -P :workspace --sandbox-state-disable-network -C <wt> -- sh -c … <dir> …`,
    /// or on Windows `… -- powershell.exe … -Command <script>`.
    pub(crate) fn unwrap_sandbox(argv: &[String]) -> Option<(Vec<String>, String)> {
        let head: Vec<&str> = argv.iter().take(8).map(String::as_str).collect();
        if head.len() < 8 || head[1..6] != ["sandbox", "-P", ":workspace", "--sandbox-state-disable-network", "-C"] || head[7] != "--" {
            return None;
        }
        let rest = &argv[8..];
        if cfg!(windows) {
            // No word of these tests holds a quote, so each odd piece is a quoted word.
            let script = rest.last().filter(|_| rest[0].ends_with("powershell.exe"))?;
            let mut words = script.split('\'').skip(1).step_by(2).map(String::from).skip(1);
            let dir = Path::new(&words.next()?).canonicalize().ok()?;
            return Some((words.collect(), dir.display().to_string()));
        }
        if rest.len() < 6 || rest[0] != "sh" || rest[1] != "-c" || rest[3] != "sh" {
            return None;
        }
        Some((rest[5..].to_vec(), rest[4].clone()))
    }

    #[test]
    fn run_test_builds_one_fixed_command_per_runner_in_the_sandbox_and_the_batch_slice() {
        let dir = scratch_worktree("rt");
        let s = Script::new(vec![
            (CHECK, 0, String::new()),
            ("pytest", 0, "x\n1 passed in 0.1s\n".into()),
            ("cargo", 101, "test result: FAILED. 0 passed; 1 failed\n".into()),
        ]);
        let ok = run_test(&req(&dir, "pytest", "tests/test_a.py::test_b[x-1]"), &s, "ragon").unwrap();
        assert!(ok.passed);
        assert_eq!(ok.summary, "1 passed in 0.1s");
        let seen = s.seen.borrow().clone();
        // First the sandbox is checked, then the test runs inside it, never bare on the host.
        assert!(seen[0].0.join(" ").ends_with(CHECK), "{:?}", seen[0].0);
        let (argv, cwd, batch) = seen[1].clone();
        assert!(batch);
        assert_eq!(argv[0], "ragon");
        assert_eq!(cwd, dir.canonicalize().unwrap());
        let (inner, start) = unwrap_sandbox(&argv).expect("sandboxed");
        assert_eq!(&inner[1..5], ["-m", "pytest", "tests/test_a.py::test_b[x-1]", "-q"]);
        assert!(inner[0].contains("python"), "{inner:?}");
        assert_eq!(start, dir.canonicalize().unwrap().display().to_string());

        let mut r = req(&dir, "cargo", "lookup::tests");
        r.cwd = Some("crate".into());
        r.package = Some("ragon-delegate".into());
        let bad = run_test(&r, &s, "/opt/ragon").unwrap();
        assert!(!bad.passed);
        assert_eq!(bad.exit_code, Some(101));
        let (argv, _, _) = s.seen.borrow()[3].clone();
        assert_eq!(argv[0], "/opt/ragon");
        let (inner, start) = unwrap_sandbox(&argv).expect("sandboxed");
        assert!(inner[0].ends_with("cargo"));
        assert_eq!(&inner[1..], ["test", "-p", "ragon-delegate", "lookup::tests"]);
        assert!(start.ends_with("crate"));
        assert!(s.seen.borrow().iter().all(|(a, _, _)| a[1] == "sandbox"), "nothing ran outside the sandbox");
    }

    #[test]
    fn cargo_run_test_with_zero_tests_run_is_not_passed() {
        let dir = scratch_worktree("rt-cargo-empty");
        let empty = "running 0 tests\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 8 filtered out\n";
        let ran = "running 1 test\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 7 filtered out\n";
        let s = Script::new(vec![
            (CHECK, 0, String::new()),
            ("missing_filter", 0, format!("{empty}{empty}")),
            ("matching_filter", 0, format!("{empty}{ran}{empty}")),
        ]);

        let result = run_test(&req(&dir, "cargo", "missing_filter"), &s, "ragon").unwrap();
        assert!(!result.passed, "an unmatched Cargo filter is not a passing test");
        assert_eq!(result.exit_code, Some(0));
        assert_eq!(result.summary, "cargo ran zero tests");
        assert!(run_test(&req(&dir, "cargo", "matching_filter"), &s, "ragon").unwrap().passed);
    }

    #[test]
    fn run_test_refuses_when_the_sandbox_does_not_start_and_never_runs_on_the_host() {
        let dir = scratch_worktree("rt-nosbx");
        let s = Script::new(vec![
            (CHECK, 1, "bwrap: setting up uid map: Permission denied\n".into()),
            ("pytest", 0, "1 passed\n".into()),
        ]);
        let err = run_test(&req(&dir, "pytest", "tests/test_a.py"), &s, "ragon").unwrap_err();
        assert!(err.contains("sandbox does not start") && err.contains("uid map"), "{err}");
        assert_eq!(s.seen.borrow().len(), 1, "only the check ran");
        // No `ragon` at all: refused the same way.
        let none = Script::new(vec![]);
        assert!(run_test(&req(&dir, "pytest", "tests/test_a.py"), &none, "ragon").unwrap_err().contains("sandbox"));
        assert_eq!(none.seen.borrow().len(), 1);
    }

    /// The sandbox has a search path of its own, so a bare name would be looked up again in there.
    /// The case runs again in a process whose search path holds no program
    /// but the git that pytest's target is checked with.
    #[test]
    fn a_test_program_that_is_not_installed_is_named_and_nothing_is_started() {
        const CASE: &str = "RAGON_MISSING_PROGRAM_CASE";
        if let Some(dir) = std::env::var_os(CASE) {
            let dir = Path::new(&dir);
            let mut missing = vec![("cargo", "cargo"), ("npm", "npm")];
            if cfg!(unix) {
                missing.push(("pytest", "python3"));
            }
            for (runner, program) in missing {
                let s = Script::new(vec![("-- true", 0, String::new()), ("-- sh", 0, "1 passed\n".into())]);
                let said = run_test(&req(dir, runner, "a_test"), &s, "ragon").map(|ran| ran.summary);
                let missing = format!("{program} was not found");
                assert!(said.as_ref().is_err_and(|error| error.contains(&missing)), "{runner}: {said:?}");
                assert_eq!(s.seen.borrow().len(), 1, "{runner}: only the sandbox was checked");
            }
            let no_sandbox = Script::new(vec![]);
            let said = run_test(&req(dir, "cargo", "a_test"), &no_sandbox, "ragon").map(|ran| ran.summary);
            assert!(said.as_ref().is_err_and(|error| error.contains("sandbox does not start")), "{said:?}");
            return;
        }
        let dir = scratch_worktree("rt-missing");
        let empty = dir.join("no-programs");
        std::fs::create_dir(&empty).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(ragon_safegit::programs::find("git").unwrap(), empty.join("git")).unwrap();
        let case = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "--include-ignored"])
            .arg("tools::tests::a_test_program_that_is_not_installed_is_named_and_nothing_is_started")
            .env(CASE, &dir)
            .env("PATH", &empty)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&case.stdout).into_owned() + &String::from_utf8_lossy(&case.stderr);
        assert!(case.status.success() && said.contains("1 passed"), "{said}");
    }

    #[test]
    fn the_tools_never_take_the_worktrees_own_interpreter() {
        let dir = scratch_worktree("rt-venv");
        let (bin, suffix) = if cfg!(windows) { (".venv/Scripts", ".exe") } else { (".venv/bin", "") };
        std::fs::create_dir_all(dir.join(bin)).unwrap();
        for tool in ["python", "ruff"] {
            std::fs::write(dir.join(bin).join(format!("{tool}{suffix}")), "").unwrap();
            assert!(!venv_tool(&dir, tool).starts_with(&dir.display().to_string()), "{tool}");
        }
    }

    #[test]
    fn run_test_refuses_anything_outside_the_closed_list() {
        let dir = scratch_worktree("rt-closed");
        let s = Script::new(vec![]);
        for (runner, target) in [("make", "x"), ("pytest", "--co"), ("pytest", "a b"), ("pytest", "x;rm"), ("pytest", "$(id)"), ("pytest", "")] {
            assert!(run_test(&req(&dir, runner, target), &s, "ragon").is_err(), "{runner} {target}");
        }
        let mut r = req(&dir, "pytest", "t.py");
        r.cwd = Some("../..".into());
        assert!(run_test(&r, &s, "ragon").is_err());
        std::fs::write(dir.join(".gitmodules"), "[submodule \"codex\"]\n\tpath = codex\n\turl = x\n").unwrap();
        std::fs::create_dir_all(dir.join("codex/codex-rs")).unwrap();
        r.runner = "cargo".into();
        r.cwd = Some("codex/codex-rs".into());
        assert!(run_test(&r, &s, "ragon").unwrap_err().contains("submodule"));
        r.runner = "pytest".into();
        r.cwd = None;
        r.cwd = None;
        r.package = Some("p".into());
        assert!(run_test(&r, &s, "ragon").is_err(), "package is cargo-only");
        // The main checkout is not a worktree.
        let main = std::env::temp_dir().join(format!("ragon-tools-main-{}", std::process::id()));
        std::fs::create_dir_all(main.join(".git")).unwrap();
        assert!(run_test(&req(&main, "pytest", "t.py"), &s, "ragon").is_err());
        assert!(s.seen.borrow().is_empty(), "nothing started");
    }

    #[test]
    fn run_test_bounds_its_output_and_clamps_the_timeout() {
        let dir = scratch_worktree("rt-bound");
        let long = (0..500).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let s = Script::new(vec![(CHECK, 0, String::new()), ("cargo", 1, long)]);
        let mut r = req(&dir, "cargo", "ui_test");
        r.lines = Some(10_000);
        r.timeout_s = Some(999_999);
        let res = run_test(&r, &s, "ragon").unwrap();
        assert!(res.truncated);
        assert!(res.tail.lines().count() <= MAX_TAIL_LINES);
        assert!(res.tail.chars().count() <= MAX_TAIL_CHARS);
        assert!(!res.passed);
    }

    #[test]
    fn git_log_reads_the_history_and_checks_the_range_against_the_file() {
        let dir = scratch_worktree("gl");
        let h1 = "a".repeat(40);
        let h2 = "b".repeat(40);
        let out = format!("{h1}\u{1f}Ann\u{1f}2015-10-01T00:00:00+00:00\u{1f}fix it\nnot a commit\n{h2}\u{1f}Bob\u{1f}2015-09-01T00:00:00+00:00\u{1f}first\n");
        let s = Script::new(vec![("log", 0, out)]);
        let r = GitLogRequest { path: "f.txt".into(), start: Some(2), end: Some(3), repo: Some(dir.display().to_string()), limit: Some(1) };
        let res = git_log(&r, &s).unwrap();
        assert_eq!(res.commits.len(), 1);
        assert!(res.truncated);
        assert_eq!(res.dropped, 1);
        assert_eq!(res.commits[0].subject, "fix it");
        let argv = s.seen.borrow()[0].0.clone();
        assert!(argv.contains(&"-L2,3:f.txt".to_string()) && argv.contains(&"-s".to_string()));

        let mut past = r.clone();
        past.end = Some(99);
        assert!(git_log(&past, &s).is_err(), "range past the end of the file");
        let mut half = r.clone();
        half.end = None;
        assert!(git_log(&half, &s).is_err());
        for bad in ["../x", "/etc/passwd", "-p", "a*b", "a:b"] {
            let mut b = r.clone();
            b.path = bad.into();
            b.start = None;
            b.end = None;
            assert!(git_log(&b, &s).is_err(), "{bad}");
        }
    }

    #[test]
    fn diff_stat_joins_status_and_numstat() {
        let dir = scratch_worktree("ds");
        let s = Script::new(vec![
            ("status", 0, " M src/a.rs\0?? new.txt\0D  old.rs\0".into()),
            ("numstat", 0, "5\t2\tsrc/a.rs\n0\t7\told.rs\n".into()),
            ("--abbrev-ref", 0, "feature\n".into()),
            ("--short", 0, "abc1234\n".into()),
        ]);
        let res = diff_stat(&DiffStatRequest { repo: Some(dir.display().to_string()) }, &s).unwrap();
        assert_eq!((res.file_count, res.added, res.deleted, res.untracked), (3, 5, 9, 1));
        assert_eq!(res.branch, "feature");
        assert_eq!(res.files[0].path, "new.txt");
        assert_eq!(res.files[0].status, "?");
    }

    /// A link at `link` that leads to the folder `target` (a junction on Windows: it needs no right).
    pub(crate) fn link_folder(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let plain = |p: &Path| p.display().to_string().replace(r"\\?\", "");
            let made = std::process::Command::new("cmd")
                .raw_arg(format!(
                    r#"/d /c mklink /J "{}" "{}""#,
                    plain(link),
                    plain(target)
                ))
                .output()
                .unwrap();
            assert!(made.status.success(), "{made:?}");
        }
    }

    /// The short name Windows keeps for `path`, if the drive keeps them.
    #[cfg(windows)]
    pub(crate) fn short_name_of(path: &Path) -> Option<String> {
        use std::os::windows::process::CommandExt;
        let plain = path.display().to_string().replace(r"\\?\", "");
        let out = std::process::Command::new("cmd")
            .raw_arg(format!(r#"/d /c for %I in ("{plain}") do @echo %~snxI"#))
            .output()
            .unwrap();
        let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !name.contains('~') {
            eprintln!("this drive keeps no short names");
            return None;
        }
        Some(name)
    }

    pub(crate) fn make_submodule_folders(dir: &Path) {
        std::fs::write(
            dir.join(".gitmodules"),
            "[submodule \"codex\"]\n\tpath = codex\n[submodule \"sub\"]\n\tpath = third_party/sub\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("codex/codex-rs")).unwrap();
        std::fs::create_dir_all(dir.join("third_party/sub/codex-rs")).unwrap();
    }

    /// Two submodules, `codex` and `third_party/sub`, on disk under `dir`, and spellings of a
    /// folder in one of them that this system resolves to it.
    pub(crate) fn submodule_spellings(dir: &Path) -> Vec<String> {
        make_submodule_folders(dir);
        link_folder(&dir.join("codex"), &dir.join("way"));
        link_folder(&dir.join("third_party"), &dir.join("parties"));
        let mut all: Vec<String> = [
            "codex/codex-rs",
            "codex/./codex-rs",
            "./codex//codex-rs",
            ".//codex/codex-rs",
            "././/codex/codex-rs",
            "third_party/./sub/codex-rs",
            "third_party//sub/codex-rs",
            "way/codex-rs",
            "./way/./codex-rs",
            "parties/sub/codex-rs",
        ]
        .map(String::from)
        .to_vec();
        if dir.join("CODEX").exists() {
            all.extend(
                [
                    "CODEX/codex-rs",
                    "Codex/Codex-RS",
                    "third_party/SUB/codex-rs",
                    "WAY/codex-rs",
                ]
                .map(String::from),
            );
        }
        #[cfg(windows)]
        {
            all.extend(
                [
                    r"codex\codex-rs",
                    r"codex/.\codex-rs",
                    r".\codex\codex-rs",
                    r"codex\\codex-rs",
                    r"Codex\codex-rs",
                    r"third_party\sub\codex-rs",
                    r"third_party\sub/codex-rs",
                    r"way\codex-rs",
                    "codex./codex-rs",
                    "codex /codex-rs",
                    r"third_party\sub.\codex-rs",
                    "codex::$INDEX_ALLOCATION/codex-rs",
                ]
                .map(String::from),
            );
            all.extend(
                short_name_of(&dir.join("third_party")).map(|n| format!("{n}/sub/codex-rs")),
            );
        }
        all
    }

    #[test]
    fn run_test_starts_in_no_submodule_however_its_folder_is_written() {
        let dir = scratch_worktree("rt-sub");
        let spellings = submodule_spellings(&dir);
        let s = Script::new(vec![
            (CHECK, 0, String::new()),
            ("cargo", 0, "ok\n".into()),
        ]);
        let mut r = req(&dir, "cargo", "x");
        let ran: Vec<&String> = spellings
            .iter()
            .filter(|cwd| {
                r.cwd = Some(cwd.to_string());
                run_test(&r, &s, "ragon").is_ok()
            })
            .collect();
        assert!(ran.is_empty(), "ran in {ran:?}");
        assert!(s.seen.borrow().is_empty(), "nothing started");
    }

    #[test]
    fn run_test_starts_in_an_ordinary_folder_however_it_is_written() {
        let dir = scratch_worktree("rt-dir").canonicalize().unwrap();
        submodule_spellings(&dir);
        for folder in ["crate/src", "codex-tools", "app/[id]", "-x"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        link_folder(&dir.join("crate"), &dir.join("to-crate"));
        let mut folders = vec![
            (".", ""),
            ("./", ""),
            ("crate", "crate"),
            ("./crate/", "crate"),
            ("crate//src/.", "crate/src"),
            ("to-crate/src", "crate/src"),
            ("codex-tools", "codex-tools"),
            ("app/[id]", "app/[id]"),
            ("./-x", "-x"),
            ("third_party", "third_party"),
        ];
        if cfg!(windows) {
            folders.extend([
                (r"crate\src", "crate/src"),
                (r".\crate\", "crate"),
                (r"crate\src/", "crate/src"),
            ]);
        }
        for (cwd, leads) in folders {
            let s = Script::new(vec![
                (CHECK, 0, String::new()),
                ("cargo", 0, "test result: ok. 1 passed; 0 failed\n".into()),
            ]);
            let mut r = req(&dir, "cargo", "x");
            r.cwd = Some(cwd.into());
            assert!(run_test(&r, &s, "ragon").unwrap().passed, "{cwd}");
            let (_, start) = unwrap_sandbox(&s.seen.borrow()[1].0).expect("sandboxed");
            assert_eq!(
                Path::new(&start),
                dir.join(leads).canonicalize().unwrap(),
                "{cwd}"
            );
        }
    }

    /// Spellings of `my sub` as a submodule's path, and files that cannot be read as one.
    pub(crate) const GITMODULES: &[&str] = &[
        "[submodule \"x\"]\n\tpath = my sub\n",
        "[submodule \"x\"]\n\tPath = my sub\n",
        "[submodule \"x\"]\n\tpath = \"my sub\"\n",
        "[submodule \"x\"]\n\tpath = \"my sub/\" # pinned\n",
        "[submodule \"x\"]\n\tpath = my sub ; pinned\n",
        "[submodule \"x\"] path = my sub\n",
        "[Submodule \"x\"]\n\turl = u\n\tpath=my\\\n sub\n",
        "[submodule \"x\"]\n\tpath = \"my\\u0020sub\"\n",
        "[submodule \"x\"\n\tpath = other\n",
        "[submodule \"x\"]\n\tpath\n",
    ];

    #[test]
    fn run_test_starts_in_no_submodule_however_gitmodules_writes_it() {
        let dir = scratch_worktree("rt-sub-file");
        std::fs::create_dir_all(dir.join("my sub/deep")).unwrap();
        let s = Script::new(vec![
            (CHECK, 0, String::new()),
            ("cargo", 0, "ok\n".into()),
        ]);
        let mut r = req(&dir, "cargo", "x");
        r.cwd = Some("my sub/deep".into());
        let ran = |what: &str| run_test(&r, &s, "ragon").is_ok().then(|| what.to_string());
        let mut all: Vec<String> = Vec::new();
        for text in GITMODULES {
            std::fs::write(dir.join(".gitmodules"), text).unwrap();
            all.extend(ran(text));
        }
        std::fs::write(
            dir.join(".gitmodules"),
            b"[submodule \"x\"]\n\tpath = \xff\n",
        )
        .unwrap();
        all.extend(ran("not text"));
        std::fs::remove_file(dir.join(".gitmodules")).unwrap();
        std::fs::create_dir(dir.join(".gitmodules")).unwrap();
        all.extend(ran("a folder"));
        std::fs::remove_dir(dir.join(".gitmodules")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("nowhere", dir.join(".gitmodules")).unwrap();
            all.extend(ran("a link"));
            std::fs::remove_file(dir.join(".gitmodules")).unwrap();
        }
        assert!(all.is_empty(), "{all:?}");
        assert!(ran("no submodule").is_some());
        std::fs::write(dir.join(".gitmodules"), "# none yet\n").unwrap();
        assert!(ran("no submodule").is_some());
        // A declaration that names no folder of the worktree leaves the submodules unknown.
        std::fs::write(
            dir.join(".gitmodules"),
            "[submodule \"x\"]\n\tpath = ../x\n",
        )
        .unwrap();
        assert!(ran("it names no folder here").is_none());
        #[cfg(unix)]
        {
            std::fs::write(dir.join("other"), "# none\n").unwrap();
            std::fs::remove_file(dir.join(".gitmodules")).unwrap();
            std::os::unix::fs::symlink("other", dir.join(".gitmodules")).unwrap();
            assert!(ran("git reads no .gitmodules through a link").is_none());
        }
    }

    #[test]
    fn run_test_starts_in_no_submodule_that_only_the_index_knows() {
        let dir = scratch_worktree("rt-gitlink");
        std::fs::create_dir_all(dir.join("vendor/sub/deep")).unwrap();
        let s = Script::new(vec![
            (CHECK, 0, String::new()),
            ("test", 0, "ok\n".into()),
        ]);
        let run = |runner: &str, cwd: Option<&str>, target: &str| {
            let mut r = req(&dir, runner, target);
            r.cwd = cwd.map(String::from);
            run_test(&r, &s, "ragon").is_ok()
        };
        assert!(
            run("cargo", Some("vendor/sub/deep"), "x") && run("pytest", None, "vendor/sub/x.py")
        );
        let link = format!("160000,{},vendor/sub", "1".repeat(40));
        let made = std::process::Command::new("git")
            .args(["update-index", "--add", "--cacheinfo", &link])
            .current_dir(&dir)
            .status()
            .unwrap();
        assert!(made.success());
        assert!(!run("cargo", Some("vendor/sub/deep"), "x"));
        assert!(!run("cargo", Some("vendor/sub"), "x"));
        assert!(!run("pytest", None, "vendor/sub/x.py"));
        assert!(run("cargo", Some("vendor"), "x"));
    }

    #[cfg(unix)]
    #[test]
    fn a_worktrees_git_file_is_itself_a_file() {
        let dir = scratch_worktree("rt-git-link");
        assert!(linked_worktree(&dir.display().to_string()).is_ok());
        std::fs::rename(dir.join(".git"), dir.join("dot-git")).unwrap();
        std::os::unix::fs::symlink("dot-git", dir.join(".git")).unwrap();
        assert!(linked_worktree(&dir.display().to_string()).is_err());
    }

    #[test]
    fn a_test_file_is_one_of_the_worktrees_own() {
        let base = scratch_worktree("rt-target").canonicalize().unwrap();
        let dir = base.join("wt");
        for folder in [
            "outside",
            "wt/tests/unit",
            "wt/nested/.git",
            "wt/codex/tests",
            "wt/app/[id]",
        ] {
            std::fs::create_dir_all(base.join(folder)).unwrap();
        }
        for file in [
            "outside/x.py",
            "wt/tests/test_a.py",
            "wt/nested/.git/x.py",
            "wt/codex/tests/x.py",
        ] {
            std::fs::write(base.join(file), "").unwrap();
        }
        own_git(&dir);
        std::fs::write(
            dir.join(".gitmodules"),
            "[submodule \"codex\"]\n\tpath = codex\n",
        )
        .unwrap();
        link_folder(&base.join("outside"), &dir.join("away"));
        link_folder(&dir.join("codex"), &dir.join("way"));
        link_folder(&dir.join("tests/unit"), &dir.join("deep"));
        let outside = base.join("outside/x.py").display().to_string();
        let outside = outside.replace(r"\\?\", "").replace('\\', "/");
        let s = Script::new(vec![
            (CHECK, 0, String::new()),
            ("test", 0, "1 passed\n".into()),
        ]);
        let run = |runner: &str, cwd: Option<&str>, target: &str| {
            let mut r = req(&dir, runner, target);
            r.cwd = cwd.map(String::from);
            // Where npm is not installed, a target that is taken ends at that.
            run_test(&r, &s, "ragon").map_or_else(|error| error.contains("npm was not found"), |_| true)
        };
        let mut ran = Vec::new();
        for (cwd, target) in [
            (None, "../outside/x.py"),
            (None, "../outside/x.py::t"),
            (None, outside.as_str()),
            (None, "/"),
            (None, ".."),
            (None, "tests/../../outside/x.py"),
            (None, "tests/../.."),
            (Some("tests"), "../../outside/x.py"),
            (Some("tests"), "../.."),
            (None, "away"),
            (None, "away/x.py"),
            (None, "away/x.py::t"),
            (Some("tests"), "../away/x.py"),
            (None, "nested/.git/x.py"),
            (None, "nested/.git"),
            (None, "codex"),
            (None, "codex/tests/x.py::t"),
            (None, "way/tests/x.py"),
            (Some("tests"), "../codex/tests/x.py"),
            (Some("tests/unit"), "../../way/tests"),
        ] {
            for runner in ["pytest", "npm"] {
                // For npm a word with neither `/` nor `.` is a pattern, not a path.
                let path = runner == "pytest" || target.contains(['/', '.']);
                if path && run(runner, cwd, target) {
                    ran.push((runner, cwd, target));
                }
            }
        }
        // pytest reads the path up to `[` as well, and the arguments a file after `@` holds.
        for target in ["..[x]", "away[x]", "codex/tests/x.py[a]", "@args.txt"] {
            if run("pytest", None, target) {
                ran.push(("pytest", None, target));
            }
        }
        assert!(ran.is_empty(), "{ran:?}");
        assert!(s.seen.borrow().is_empty(), "nothing started");

        let inside = dir.join("tests/test_a.py").display().to_string();
        let inside = inside.replace(r"\\?\", "").replace('\\', "/");
        for (runner, cwd, target) in [
            ("pytest", None, "tests/test_a.py::T::test_x[a/b-1.0]"),
            ("pytest", None, "tests"),
            ("pytest", None, "."),
            ("pytest", None, "tests/test_new.py"),
            ("pytest", None, "app/[id]/test_a.py"),
            ("pytest", None, "tests/unit/../test_a.py"),
            ("pytest", Some("tests/unit"), "../test_a.py::t"),
            ("pytest", Some("tests"), "../tests/test_a.py"),
            ("npm", Some("tests/unit"), "../test_a.py"),
            ("npm", None, "keymap"),
            ("npm", None, "ui.test"),
            ("npm", None, "tests/a.test.ts:12"),
            ("npm", None, "@scope/ui"),
            ("npm", None, "app/[id]"),
            ("cargo", None, "codex::tests"),
            ("cargo", None, "a::b/../c"),
        ] {
            assert!(run(runner, cwd, target), "{runner} {cwd:?} {target}");
        }
        if cfg!(unix) {
            assert!(run("pytest", None, &inside), "{inside}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_reading_tools_read_only_files_of_the_repository() {
        use crate::lookup::IndexBackend;
        let dir = scratch_worktree("rt-read");
        let pipe = dir.join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap();
        assert!(made.success());
        std::fs::create_dir_all(dir.join("nested/.git")).unwrap();
        std::fs::write(dir.join("nested/.git/config"), "1\n2\n3\n").unwrap();
        // A pipe has no end to read to.
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let s = Script::new(vec![("log", 0, String::new())]);
            let of = |path: &str| {
                let range = (Some(1), Some(2));
                let repo = Some(dir.display().to_string());
                git_log(
                    &GitLogRequest {
                        path: path.into(),
                        start: range.0,
                        end: range.1,
                        repo,
                        limit: None,
                    },
                    &s,
                )
                .is_ok()
            };
            let read = [of("f.txt"), of("nested/.git/config"), of("pipe")];
            done.send((read, crate::lookup::SystemIndex.read_lines(&pipe).is_ok()))
                .unwrap();
        });
        let read = wait
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("both end");
        assert_eq!(read, ([true, false, false], false));
    }
}
