"""The Admin Night Shift page's queue helpers: reorder, reports, take or drop (RQ-21.1, RQ-21.2)."""

import json
import subprocess
from pathlib import Path

import pytest

from dreamference.night_shift import NightShiftAdmin, NightShiftRunner


def make_task(night: Path, task_id: str, **fields) -> None:
    folder = night / "tasks"
    folder.mkdir(parents=True, exist_ok=True)
    record = {"id": task_id, "status": "queued", "repo": "/nonexistent", **fields}
    (folder / f"{task_id}.json").write_text(json.dumps(record), encoding="utf-8")


def read(night: Path, task_id: str) -> dict:
    return json.loads((night / "tasks" / f"{task_id}.json").read_text(encoding="utf-8"))


def test_reorder_sets_the_run_order_the_runner_uses(tmp_path):
    for task_id in ("a", "b", "c"):
        make_task(tmp_path, task_id)
    make_task(tmp_path, "d", status="done")
    assert NightShiftAdmin.queue(tmp_path) == ["a", "b", "c"]
    assert NightShiftAdmin.reorder(tmp_path, ["c", "a", "b"]) == ["c", "a", "b"]
    assert [t["id"] for t in NightShiftRunner.pending_tasks(tmp_path)] == ["c", "a", "b"]


@pytest.mark.parametrize("ids", [["a"], ["a", "a", "b"], ["a", "b", "x"], ["d", "a", "b"]])
def test_reorder_refuses_anything_but_every_waiting_task_once(tmp_path, ids):
    for task_id in ("a", "b"):
        make_task(tmp_path, task_id)
    make_task(tmp_path, "d", status="done")
    with pytest.raises(ValueError):
        NightShiftAdmin.reorder(tmp_path, ids)
    assert "rank" not in read(tmp_path, "a")


def test_reports_list_newest_first_and_read_only_listed_names(tmp_path):
    reports = tmp_path / "reports"
    reports.mkdir()
    for name in ("2026-12-01.md", "2026-12-02.md", "2026-12-02-2.md", "notes.md"):
        (reports / name).write_text(f"# {name}", encoding="utf-8")
    (tmp_path / "secret.md").write_text("no", encoding="utf-8")
    assert NightShiftAdmin.reports(tmp_path) == [
        "2026-12-02.md",
        "2026-12-02-2.md",
        "2026-12-01.md",
    ]
    assert NightShiftAdmin.read_report(tmp_path, "2026-12-01.md") == "# 2026-12-01.md"
    for bad in ("../secret.md", "notes.md", "2026-12-09.md", "/etc/passwd"):
        with pytest.raises(FileNotFoundError):
            NightShiftAdmin.read_report(tmp_path, bad)
    assert NightShiftAdmin.reports(tmp_path / "missing") == []


def git(repo: Path, *args: str) -> str:
    return subprocess.run(
        ["git", "-C", str(repo), *args], capture_output=True, text=True, check=True
    ).stdout


def test_take_keeps_the_branch_and_drop_deletes_it_once(tmp_path):
    repo = tmp_path / "repo"
    repo.mkdir()
    git(repo, "init", "-q", "-b", "main")
    git(
        repo,
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "x",
    )
    git(repo, "branch", "night/one")
    git(repo, "branch", "night/two")
    night = tmp_path / "night"
    make_task(night, "one", status="done", repo=str(repo), branch="night/one")
    make_task(night, "two", status="done", repo=str(repo), branch="night/two")
    make_task(night, "wait")
    assert NightShiftAdmin.decide(night, "one", "taken")["branchDeleted"] is False
    assert NightShiftAdmin.decide(night, "two", "dropped")["branchDeleted"] is True
    branches = git(repo, "branch", "--list", "night/*")
    assert "night/one" in branches and "night/two" not in branches
    assert read(night, "two")["decision"] == "dropped"
    with pytest.raises(ValueError):
        NightShiftAdmin.decide(night, "one", "dropped")
    with pytest.raises(ValueError):
        NightShiftAdmin.decide(night, "wait", "taken")
    with pytest.raises(ValueError):
        NightShiftAdmin.decide(night, "one", "merged")
    with pytest.raises(ValueError):
        NightShiftAdmin.decide(night, "../one", "taken")


def test_drop_refuses_a_branch_that_is_not_a_night_branch_and_records_nothing(tmp_path):
    for branch in ("--force", "main", "night/../main"):
        make_task(tmp_path, "x", status="done", branch=branch, repo=str(tmp_path))
        with pytest.raises(ValueError):
            NightShiftAdmin.decide(tmp_path, "x", "dropped")
        assert "decision" not in read(tmp_path, "x")


def test_a_task_without_a_branch_can_be_dropped(tmp_path):
    make_task(tmp_path, "x", status="no-change")
    assert NightShiftAdmin.decide(tmp_path, "x", "dropped")["branchDeleted"] is False


def test_the_shown_order_is_the_run_order_across_two_repositories(tmp_path):
    for task_id, repo in (("a", "r1"), ("b", "r1"), ("c", "r2"), ("d", "r2")):
        make_task(tmp_path, task_id, repo=repo)
    # Unranked: the run alternates between repositories, and the page says so.
    expected = [
        t["id"] for t in NightShiftRunner.round_robin(NightShiftRunner.pending_tasks(tmp_path))
    ]
    assert expected == ["a", "c", "b", "d"]
    assert NightShiftAdmin.queue(tmp_path) == expected
    # Ranked: the set order is the run order, whatever the repositories.
    NightShiftAdmin.reorder(tmp_path, ["a", "b", "c", "d"])
    run = [t["id"] for t in NightShiftRunner.round_robin(NightShiftRunner.pending_tasks(tmp_path))]
    assert run == ["a", "b", "c", "d"]
    assert NightShiftAdmin.queue(tmp_path) == run


def test_runner_night_status_projects_queued_work(tmp_path, monkeypatch):
    from dreamference.admin.runner import AdminRunner
    from dreamference.night_shift.night_shift_queue import NightShiftQueue
    from dreamference.night_shift.night_shift_scheduler import NightShiftScheduler
    from dreamference.vllm_server.model_gate import ModelGate

    monkeypatch.setattr(ModelGate, "paused_until", staticmethod(lambda: None))
    monkeypatch.setattr(NightShiftQueue, "night_dir", staticmethod(lambda: tmp_path))
    monkeypatch.setattr(NightShiftScheduler, "is_enabled", staticmethod(lambda: True))
    monkeypatch.setattr(
        NightShiftScheduler, "configured_window", staticmethod(lambda: "22:00-06:00")
    )
    monkeypatch.setattr(
        NightShiftQueue,
        "tasks",
        staticmethod(
            lambda _: [
                {
                    "id": "queued-job",
                    "status": "queued",
                    "repo": "sample",
                    "task": "Check the build",
                }
            ]
        ),
    )
    answer = AdminRunner.run({"action": "night.status", "inputs": {}}, airgapped=False)
    assert answer["ok"]
    assert answer["fields"]["queue"] == [
        {"id": "queued-job", "text": "Check the build", "status": "queued"}
    ]
