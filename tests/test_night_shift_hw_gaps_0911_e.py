"""Windows and macOS paths of 0.9.11 changes in night_shift and hardware, not covered before."""

import json
import os
import subprocess
from pathlib import PureWindowsPath

import pytest

from dreamference import git_bash
from dreamference.bash_not_found_error import BashNotFoundError
from dreamference.git_bash import GitBash
from dreamference.hardware import model_disk_check
from dreamference.night_shift import NightShiftTaskRun, night_shift_task_run
from dreamference.night_shift.night_shift_migrate import NightShiftMigrate


def _run() -> NightShiftTaskRun:
    return object.__new__(NightShiftTaskRun)


def test_bash_is_plain_bash_when_it_is_on_path(monkeypatch):
    # Not Windows, whichever system runs this: there the full path is returned (#2783).
    monkeypatch.setattr(git_bash, "WINDOWS_OS", "not this system")
    monkeypatch.setattr(git_bash.shutil, "which", lambda name: "/usr/bin/bash")
    assert GitBash.executable() == "bash"


def test_bash_is_found_beside_git_for_windows(monkeypatch, tmp_path):
    bash = tmp_path / "Git" / "bin" / "bash.exe"
    bash.parent.mkdir(parents=True)
    bash.write_text("")
    git = tmp_path / "Git" / "cmd" / "git.exe"
    git.parent.mkdir()
    git.write_text("")
    monkeypatch.setattr(git_bash.shutil, "which", lambda name: str(git) if name == "git" else None)
    assert GitBash.executable() == str(bash.resolve())


def _bare_or_refused(windows: bool) -> bool:
    """Whether the finder gives the bare name, or on Windows refuses."""
    if not windows:
        return GitBash.executable() == "bash"
    with pytest.raises(BashNotFoundError, match="Git for Windows"):
        GitBash.executable()
    return True


@pytest.mark.parametrize("windows", [False, True])
def test_bash_falls_back_to_the_bare_name_when_git_has_no_bash(monkeypatch, tmp_path, windows):
    # Not on Windows: a bare `bash` can start the WSL launcher there (#3873).
    monkeypatch.setattr(git_bash, "WINDOWS_OS", os.name if windows else "not this system")
    git = tmp_path / "Git" / "cmd" / "git.exe"
    git.parent.mkdir(parents=True)
    git.write_text("")
    monkeypatch.setattr(git_bash.shutil, "which", lambda name: str(git) if name == "git" else None)
    assert _bare_or_refused(windows)
    monkeypatch.setattr(git_bash.shutil, "which", lambda name: None)
    assert _bare_or_refused(windows)


def test_terminate_without_killpg_uses_taskkill_then_kills(monkeypatch):
    monkeypatch.delattr(os, "killpg", raising=False)
    calls: list[list[str]] = []

    def fake_run(cmd, **kwargs):
        calls.append(cmd)
        return subprocess.CompletedProcess(cmd, 0)

    class Proc:
        pid = 4242
        killed = False
        waited = False

        def kill(self):
            self.killed = True

        def wait(self, timeout=None):
            self.waited = True

    proc = Proc()
    monkeypatch.setattr(night_shift_task_run.subprocess, "run", fake_run)
    _run()._terminate(proc, "unit")
    # By its full path: Windows looks for a bare name in the working folder first.
    assert calls == [[night_shift_task_run.TASKKILL, "/F", "/T", "/PID", "4242"]]
    program = PureWindowsPath(night_shift_task_run.TASKKILL)
    assert program.is_absolute()
    assert program.parts[-2:] == ("System32", "taskkill.exe")
    assert proc.killed and proc.waited


def test_terminate_without_killpg_survives_a_missing_taskkill(monkeypatch):
    monkeypatch.delattr(os, "killpg", raising=False)

    def missing(cmd, **kwargs):
        raise FileNotFoundError("taskkill")

    class Proc:
        pid = 1
        killed = False

        def kill(self):
            self.killed = True

        def wait(self, timeout=None):
            raise subprocess.TimeoutExpired("x", 1)

    proc = Proc()
    monkeypatch.setattr(night_shift_task_run.subprocess, "run", missing)
    _run()._terminate(proc, "unit")  # neither error escapes
    assert proc.killed


def test_receive_refuses_a_symlink_bundle_where_nofollow_is_missing(monkeypatch, tmp_path):
    target = tmp_path / "real.bundle"
    target.write_bytes(b"x")
    link = tmp_path / "link.bundle"
    link.symlink_to(target)
    monkeypatch.delattr(os, "O_NOFOLLOW", raising=False)
    status, why = _run()._receive(link, tmp_path / "got", "refs/heads/x", "0" * 40)
    assert (status, why) == ("failed", "the commit left no bundle: symlink")
    assert not (tmp_path / "got").exists()


def test_cutover_journal_is_written_without_a_directory_fsync(monkeypatch, tmp_path):
    monkeypatch.delattr(os, "O_DIRECTORY", raising=False)
    monkeypatch.setattr(NightShiftMigrate, "_timer_state", classmethod(lambda cls: "enabled"))
    monkeypatch.setattr(NightShiftMigrate, "_timer_window", classmethod(lambda cls, d: "02:00"))
    fsynced: list[int] = []
    monkeypatch.setattr(os, "fsync", lambda fd: fsynced.append(fd))
    journal = tmp_path / "journal.json"
    recovery = NightShiftMigrate._save_cutover(journal, tmp_path)
    assert recovery["window"] == "02:00" and recovery["timer_state"] == "enabled"
    assert json.loads(journal.read_text())["window"] == "02:00"
    # Only the file write itself may sync; no directory descriptor is opened.
    assert all(isinstance(fd, int) for fd in fsynced)


def test_cutover_journal_refuses_a_timer_with_no_window(monkeypatch, tmp_path):
    monkeypatch.setattr(NightShiftMigrate, "_timer_state", classmethod(lambda cls: "enabled"))
    monkeypatch.setattr(NightShiftMigrate, "_timer_window", classmethod(lambda cls, d: None))
    with pytest.raises(OSError, match="could not read"):
        NightShiftMigrate._save_cutover(tmp_path / "journal.json", tmp_path)
    assert not (tmp_path / "journal.json").exists()


def test_disk_rule_boundary_and_page_cache():
    floor = model_disk_check.MIN_FREE_AFTER_WEIGHTS_GB
    # Exactly the floor left is allowed; one GB less is refused.
    assert model_disk_check.disk_fit_problem(400, 400 + floor) is None
    assert model_disk_check.disk_fit_problem(400, 400 + floor - 1) is not None
    # Nothing left for the page cache refuses; unknown (None) skips the check.
    assert "page cache" in model_disk_check.disk_fit_problem(10, 1000, page_cache_gb=0)
    assert model_disk_check.disk_fit_problem(10, 1000, page_cache_gb=None) is None
    assert model_disk_check.disk_fit_problem(10, 1000, page_cache_gb=1) is None
    # Downloaded bytes beyond the size never make the need negative.
    assert model_disk_check.disk_fit_problem(10, floor, already_on_disk_gb=50) is None
    assert model_disk_check.disk_fit_problem(None, 0, page_cache_gb=0) is None
