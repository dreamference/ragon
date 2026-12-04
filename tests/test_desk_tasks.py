"""The desk quality set (specs/DREAMFERENCE_RAGON_DESK_WORK.md §9): 60 tasks, 15 per type.

Each task folder under ``tests/desk/<type>/<task>/`` holds its input files, ``request.md``,
``check.py`` and a stored ``reference/`` output. Here every checker runs against its reference
output (it must pass), against a blank copy of that output and against the inputs alone (it must
fail both), so a checker that passes everything fails CI. No model and no agent runs here.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Final

import pytest

from tests.desk._break import blank_file, blank_tree

DESK: Final[Path] = Path(__file__).resolve().parent / "desk"
REPO: Final[Path] = Path(__file__).resolve().parents[1]
TYPES: Final[tuple[str, ...]] = ("doc", "sheet", "slides", "pdf")
PER_TYPE: Final[int] = 15
MAX_BYTES: Final[int] = 15 * 1024 * 1024
RESERVED: Final[frozenset[str]] = frozenset({"reference", "check.py", "request.md", "__pycache__"})


def _tasks() -> list[Path]:
    return sorted(p.parent for t in TYPES for p in (DESK / t).glob("*/check.py"))


def _ids() -> list[str]:
    return [f"{p.parent.name}/{p.name}" for p in _tasks()]


def _workdir(task: Path, tmp: Path, mode: str) -> Path:
    """Lay out a desk folder: the task's inputs, then (per mode) its reference output."""
    work = tmp / "desk"
    work.mkdir()
    for item in task.iterdir():
        if item.name in RESERVED:
            continue
        if item.name == "inputs" and item.is_dir():
            shutil.copytree(item, work, dirs_exist_ok=True)
        elif item.is_dir():
            shutil.copytree(item, work / item.name)
        else:
            shutil.copy2(item, work / item.name)
    if mode != "inputs":
        shutil.copytree(task / "reference", work, dirs_exist_ok=True)
    if mode == "blank":
        for item in (task / "reference").iterdir():
            target = work / item.name
            if target.is_dir():
                blank_tree(target)
            elif target.is_file():
                blank_file(target)
    return work


def _run(task: Path, work: Path) -> subprocess.CompletedProcess[str]:
    env = dict(os.environ, PYTHONPATH=str(REPO), PYTHONDONTWRITEBYTECODE="1")
    return subprocess.run(
        [sys.executable, str(task / "check.py"), str(work)],
        capture_output=True,
        text=True,
        env=env,
        cwd=str(work.parent),
        timeout=120,
        check=False,
    )


def test_the_set_has_fifteen_tasks_per_type() -> None:
    for kind in TYPES:
        names = sorted(p.parent.name for p in (DESK / kind).glob("*/check.py"))
        assert len(names) == PER_TYPE, (kind, names)
    assert len(_tasks()) == PER_TYPE * len(TYPES)


@pytest.mark.parametrize("task", _tasks(), ids=_ids())
def test_every_task_folder_is_complete(task: Path) -> None:
    request = (task / "request.md").read_text(encoding="utf-8").strip()
    assert len(request.split()) >= 8
    assert (task / "reference").is_dir() and any((task / "reference").rglob("*"))


@pytest.mark.parametrize("task", _tasks(), ids=_ids())
def test_checker_passes_its_reference_output(task: Path, tmp_path: Path) -> None:
    done = _run(task, _workdir(task, tmp_path, "reference"))
    assert done.returncode == 0, done.stderr[-800:]
    assert "PASS" in done.stdout


@pytest.mark.parametrize("task", _tasks(), ids=_ids())
def test_checker_fails_a_blank_copy_of_the_output(task: Path, tmp_path: Path) -> None:
    done = _run(task, _workdir(task, tmp_path, "blank"))
    assert done.returncode == 1, (done.returncode, done.stdout[-300:], done.stderr[-300:])
    assert "FAIL" in done.stderr


@pytest.mark.parametrize("task", _tasks(), ids=_ids())
def test_checker_fails_when_the_task_was_not_done(task: Path, tmp_path: Path) -> None:
    done = _run(task, _workdir(task, tmp_path, "inputs"))
    assert done.returncode == 1, (done.returncode, done.stdout[-300:], done.stderr[-300:])
    assert "FAIL" in done.stderr


def test_the_set_stays_under_fifteen_mebibytes() -> None:
    total = sum(p.stat().st_size for p in DESK.rglob("*") if p.is_file())
    assert total < MAX_BYTES, total
