"""Second-benchmark harness tests: container-safe agent kill, dirty-tree snapshot, and task lists."""

from __future__ import annotations

import importlib.util
import subprocess
from pathlib import Path
from types import ModuleType

import pytest

from dreamference.node.service_key import KEY_VARIABLE, ServiceKey
from dreamference.swe_bench.swe_bench_docker import SweBenchDocker

REPO = Path(__file__).resolve().parents[1]
SCRIPT = REPO / "scripts" / "swe_bench_extra_bench.py"
NOTES = REPO / "docs" / "dev" / "swe-bench-second-benchmarks.md"
LISTS_DIR = REPO / "docs" / "dev" / "swe-bench"


def _harness() -> ModuleType:
    spec = importlib.util.spec_from_file_location("swe_bench_extra_bench", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_the_extra_benchmark_container_start_names_the_key_without_its_value(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setattr(ServiceKey, "read", lambda: "fixture-value")
    monkeypatch.setattr(SweBenchDocker, "ensure_network", lambda name: "172.30.0.1")
    monkeypatch.setattr(SweBenchDocker, "image_path", lambda image: "/usr/bin:/bin")
    harness = _harness()
    agent = harness.RagonAgent(tmp_path, 60)

    args, env = agent.container_args("fixture-image", tmp_path)

    assert KEY_VARIABLE in args
    assert all("fixture-value" not in arg for arg in args)
    assert env[KEY_VARIABLE] == "fixture-value"
    calls = []

    def docker(command, **kwargs):
        calls.append((command, kwargs.get("env")))
        return subprocess.CompletedProcess(command, 0, "", "")

    monkeypatch.setattr(subprocess, "run", docker)
    with harness.Container(
        "fixture-image", network=agent.network, cpus=1, memory_mb=128, run_args=args, run_env=env
    ):
        pass
    command, env = calls[0]
    assert command[:2] == ["docker", "run"]
    assert env is not None and env[KEY_VARIABLE] == "fixture-value"
    assert calls[1][1] is None


def _fake_proc(root: Path) -> None:
    for pid, argv in {
        1: b"/sbin/docker-init\0--\0sleep\0infinity\0",
        7: b"sleep\0infinity\0",
        20: b"ragon\0exec\0task\0",
        21: b"python3\0-m\0http.server\0",
    }.items():
        (root / str(pid)).mkdir()
        (root / str(pid) / "cmdline").write_bytes(argv)


def test_the_kill_step_spares_init_and_the_sleep_that_keeps_the_container_alive(
    tmp_path: Path,
) -> None:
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


def test_the_attempt_uses_that_script_not_a_blanket_kill() -> None:
    source = SCRIPT.read_text(encoding="utf-8")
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
    (repo / "a.txt").write_text("base\n", encoding="utf-8")
    subprocess.run([*git, "add", "-A"], check=True)
    subprocess.run([*git, "commit", "-q", "-m", "base"], check=True)
    return repo


def test_the_snapshot_commits_work_the_agent_left_uncommitted(tmp_path: Path) -> None:
    repo = _repo(tmp_path)
    (repo / "a.txt").write_text("edited\n", encoding="utf-8")
    (repo / "new.txt").write_text("new\n", encoding="utf-8")
    (repo / ".git" / "index.lock").write_text("", encoding="utf-8")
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


def test_the_snapshot_leaves_a_clean_tree_alone(tmp_path: Path) -> None:
    repo = _repo(tmp_path)
    done = _snapshot(repo, tmp_path)
    assert done.returncode == 0, done.stderr
    assert done.stdout == ""


def test_the_prompt_follows_a_double_dash_so_a_leading_dash_is_not_an_option() -> None:
    assert '"--", prompt,' in SCRIPT.read_text(encoding="utf-8")


def test_deepswe_bounds_the_attempt_by_the_cap_not_a_fixed_1800() -> None:
    source = SCRIPT.read_text(encoding="utf-8")
    assert "agent.cap if agent else 0" in source
    assert '.get("timeout_sec", 1800)), 1800)' not in source


def _task_names(name: str) -> list[str]:
    lines = (LISTS_DIR / name).read_text(encoding="utf-8").splitlines()
    return [line.strip() for line in lines if line.strip()]


def test_validated_and_nightly_task_lists_and_notes_exist_without_measured_figures() -> None:
    assert (LISTS_DIR / "deepswe-mars-base.Dockerfile").is_file()
    tb_val = _task_names("terminal-bench-21-validated.txt")
    tb_night = _task_names("terminal-bench-21-nightly-30.txt")
    ds_val = _task_names("deepswe-validated.txt")
    ds_night = _task_names("deepswe-nightly-20.txt")
    assert len(tb_val) == 77 and len(set(tb_val)) == 77
    assert len(tb_night) == 30 and set(tb_night) <= set(tb_val)
    assert len(ds_val) == 99 and len(set(ds_val)) == 99
    assert len(ds_night) == 20 and set(ds_night) <= set(ds_val)

    notes = NOTES.read_text(encoding="utf-8")
    source = SCRIPT.read_text(encoding="utf-8")
    assert "Terminal-Bench 2.1" in notes and "DeepSWE" in notes
    for forbidden in ("Proof, 2026-12-07", "All four rewards", "87 of 99 tasks edited"):
        assert forbidden not in notes
        assert forbidden not in source
