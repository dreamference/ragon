"""The second-benchmark harness: the end-of-attempt kill must leave the container alive for grading."""

import importlib.util
import subprocess
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "swe_bench_extra_bench.py"


def _harness():
    spec = importlib.util.spec_from_file_location("swe_bench_extra_bench", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _fake_proc(root: Path) -> None:
    """A process table as `docker run --init ... sleep infinity` shows it, plus two agent leftovers."""
    for pid, argv in {
        1: b"/sbin/docker-init\0--\0sleep\0infinity\0",
        7: b"sleep\0infinity\0",
        20: b"ragon\0exec\0task\0",
        21: b"python3\0-m\0http.server\0",
    }.items():
        (root / str(pid)).mkdir()
        (root / str(pid) / "cmdline").write_bytes(argv)


def test_the_kill_step_spares_init_and_the_sleep_that_keeps_the_container_alive(tmp_path):
    _fake_proc(tmp_path)
    script = _harness().KILL_AGENT_SCRIPT
    done = subprocess.run(
        ["sh", "-c", script],
        env={"PROCFS": str(tmp_path), "KILL": "echo", "PATH": "/usr/bin:/bin"},
        capture_output=True,
        text=True,
        check=False,
    )
    killed = sorted(int(line.split()[-1]) for line in done.stdout.splitlines())
    assert killed == [20, 21]


def test_the_attempt_uses_that_script_not_a_blanket_kill():
    source = SCRIPT.read_text()
    assert "kill -9 -1" not in source.replace("`kill -9 -1`", "")
    assert '"sh", "-c", KILL_AGENT_SCRIPT' in source


def _snapshot(repo: Path, home: Path) -> subprocess.CompletedProcess[str]:
    env = {"REPO": str(repo), "HOME": str(home), "PATH": "/usr/bin:/bin"}
    return subprocess.run(
        ["bash", "-c", _harness().SNAPSHOT_SCRIPT],
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )


def _repo(tmp_path: Path) -> Path:
    repo = tmp_path / "app"
    repo.mkdir()
    git = ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@localhost"]
    subprocess.run([*git, "init", "-q"], check=True)
    (repo / "a.txt").write_text("base\n")
    subprocess.run([*git, "add", "-A"], check=True)
    subprocess.run([*git, "commit", "-q", "-m", "base"], check=True)
    return repo


def test_the_snapshot_commits_work_the_agent_left_uncommitted(tmp_path):
    repo = _repo(tmp_path)
    (repo / "a.txt").write_text("edited\n")
    (repo / "new.txt").write_text("new\n")
    (repo / ".git" / "index.lock").write_text("")  # left by the kill
    done = _snapshot(repo, tmp_path)
    assert done.returncode == 0, done.stderr
    assert "snapshot" in done.stdout
    status = subprocess.run(
        ["git", "-C", str(repo), "status", "--porcelain"],
        capture_output=True,
        text=True,
        check=True,
    )
    assert status.stdout == ""
    changed = subprocess.run(
        ["git", "-C", str(repo), "diff", "--name-only", "HEAD~1", "HEAD"],
        capture_output=True,
        text=True,
        check=True,
    )
    assert changed.stdout.split() == ["a.txt", "new.txt"]


def test_the_snapshot_leaves_a_clean_tree_alone(tmp_path):
    repo = _repo(tmp_path)
    done = _snapshot(repo, tmp_path)
    assert done.returncode == 0, done.stderr
    assert done.stdout == ""


def test_the_prompt_follows_a_double_dash_so_a_leading_dash_is_not_an_option():
    assert '"--", prompt,' in SCRIPT.read_text()


def test_deepswe_bounds_the_attempt_by_the_cap_not_a_fixed_1800():
    source = SCRIPT.read_text()
    assert "agent.cap if agent else 0" in source
    assert '.get("timeout_sec", 1800)), 1800)' not in source
