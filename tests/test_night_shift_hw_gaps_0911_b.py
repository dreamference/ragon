"""Tests for 0.9.11 behaviour in night_shift and hardware that had none."""

from __future__ import annotations

import os
import sys
import types
from pathlib import Path, PureWindowsPath

import pytest

from dreamference.hardware.adapter_store import AdapterStore
from dreamference.night_shift import night_shift_index as index_module
from dreamference.night_shift.background_quiet_hours import BackgroundQuietHours
from dreamference.night_shift.night_shift_index import NightShiftIndex
from dreamference.night_shift.night_shift_queue import NightShiftQueue
from dreamference.night_shift.night_shift_remote import NO_SUCH_TASK, NightShiftRemote

JOB = "20261201-0102-abc"


def _os_named(name: str) -> types.SimpleNamespace:
    """A stand-in for the module's `os` that reports another platform (pathlib keeps the real one)."""
    return types.SimpleNamespace(**{**vars(os), "name": name})


def test_executable_on_windows_prefers_exe_then_cmd(tmp_path: Path, monkeypatch) -> None:
    (tmp_path / "bin").mkdir()
    monkeypatch.setattr(index_module, "INSTALL_DIR", str(tmp_path))
    monkeypatch.setattr(index_module, "os", _os_named("nt"))
    assert NightShiftIndex.executable() is None
    (tmp_path / "bin" / "ragon-code.cmd").write_text("x")
    assert NightShiftIndex.executable() == str(tmp_path / "bin" / "ragon-code.cmd")
    (tmp_path / "bin" / "ragon-code.exe").write_text("x")
    assert NightShiftIndex.executable() == str(tmp_path / "bin" / "ragon-code.exe")


@pytest.mark.skipif(sys.platform == "win32", reason="NTFS has no exec bit to test")
def test_executable_off_windows_ignores_exe_and_needs_the_exec_bit(
    tmp_path: Path, monkeypatch
) -> None:
    (tmp_path / "bin").mkdir()
    monkeypatch.setattr(index_module, "INSTALL_DIR", str(tmp_path))
    monkeypatch.setattr(index_module, "os", _os_named("posix"))
    (tmp_path / "bin" / "ragon-code.exe").write_text("x")
    assert NightShiftIndex.executable() is None
    binary = tmp_path / "bin" / "ragon-code"
    binary.write_text("x")
    binary.chmod(0o644)
    assert NightShiftIndex.executable() is None
    binary.chmod(0o755)
    assert NightShiftIndex.executable() == str(binary)


def test_stop_without_killpg_uses_taskkill_then_kills_the_process(monkeypatch) -> None:
    calls: list[list[str]] = []
    monkeypatch.delattr(os, "killpg", raising=False)
    monkeypatch.setattr(
        index_module.subprocess,
        "run",
        lambda cmd, **_k: calls.append(cmd) or types.SimpleNamespace(returncode=0),
    )
    events: list[str] = []
    process = types.SimpleNamespace(
        pid=4242,
        kill=lambda: events.append("kill"),
        wait=lambda timeout=None: events.append("wait"),
    )
    NightShiftIndex._stop(process)  # type: ignore[arg-type]
    # By its full path: Windows looks for a bare name in the working folder first.
    assert calls == [[index_module.TASKKILL, "/F", "/T", "/PID", "4242"]]
    program = PureWindowsPath(index_module.TASKKILL)
    assert program.is_absolute()
    assert program.parts[-2:] == ("System32", "taskkill.exe")
    assert events == ["kill", "wait"]


def test_stop_without_killpg_survives_a_missing_taskkill(monkeypatch) -> None:
    monkeypatch.delattr(os, "killpg", raising=False)

    def missing(*_a: object, **_k: object) -> None:
        raise FileNotFoundError("taskkill")

    monkeypatch.setattr(index_module.subprocess, "run", missing)
    killed: list[str] = []
    process = types.SimpleNamespace(
        pid=1, kill=lambda: killed.append("kill"), wait=lambda timeout=None: None
    )
    NightShiftIndex._stop(process)  # type: ignore[arg-type]
    assert killed == ["kill"]


def test_index_start_is_refused_while_the_node_is_paused(tmp_path: Path) -> None:
    cfg = tmp_path / "config.toml"
    cfg.write_text("")
    assert BackgroundQuietHours.refusal("index", path=cfg) is None
    (tmp_path / "index-paused").write_text("")
    assert BackgroundQuietHours.refusal("index", path=cfg) == "Indexing is paused on this node."
    # The pause marker is about the index only.
    assert BackgroundQuietHours.refusal("night", path=cfg) is None
    assert BackgroundQuietHours.refusal("benchmark", path=cfg) is None


def test_remote_status_tells_only_tasks_from_another_node(monkeypatch) -> None:
    tasks = {
        JOB: {"remote": True, "status": "done", "result": "ok", "attempts": 2, "secret": "x"},
        "20261201-0102-def": {"status": "queued", "result": None, "attempts": 0},
    }
    monkeypatch.setattr(NightShiftQueue, "night_dir", classmethod(lambda cls: Path("/nowhere")))
    monkeypatch.setattr(NightShiftQueue, "read", classmethod(lambda cls, d, tid: tasks.get(tid)))
    assert NightShiftRemote.status(JOB) == {"status": "done", "result": "ok", "attempts": 2}
    assert NightShiftRemote.status("20261201-0102-def") is None  # the owner's own task
    assert NightShiftRemote.status("20261201-0102-fff") is None  # unknown
    assert NightShiftRemote.status("../../etc/passwd") is None  # not a job id
    assert NO_SUCH_TASK == "no such task from another node"


def test_adapter_store_lock_falls_back_to_msvcrt(tmp_path: Path, monkeypatch) -> None:
    modes: list[tuple[int, int]] = []
    fake = types.SimpleNamespace(
        LK_LOCK=1, LK_UNLCK=2, locking=lambda fd, mode, n: modes.append((mode, n))
    )
    monkeypatch.setitem(sys.modules, "fcntl", None)
    monkeypatch.setitem(sys.modules, "msvcrt", fake)
    monkeypatch.setattr(AdapterStore, "folder", classmethod(lambda cls: tmp_path))
    try:
        with AdapterStore._locked():
            assert modes == [(1, 1)]
    except ImportError:
        pytest.skip("this interpreter raises ImportError, not ModuleNotFoundError, for None")
    assert modes == [(1, 1), (2, 1)]


def test_adapter_store_lock_without_either_module_still_runs(tmp_path: Path, monkeypatch) -> None:
    monkeypatch.setitem(sys.modules, "fcntl", None)
    monkeypatch.setitem(sys.modules, "msvcrt", None)
    monkeypatch.setattr(AdapterStore, "folder", classmethod(lambda cls: tmp_path))
    ran = []
    try:
        with AdapterStore._locked():
            ran.append(1)
    except ImportError:
        pytest.skip("ImportError, not ModuleNotFoundError")
    assert ran == [1]
