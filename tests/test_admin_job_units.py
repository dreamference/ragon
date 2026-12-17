"""Job units on launchd and Task Scheduler, against a stand-in for the platform's commands.

The manager's own behaviour is proved on a Mac and a Windows box, not here.
"""

import os
import plistlib
import subprocess
import time
from pathlib import Path

import pytest

from dreamference.admin.job_units import NativeJobUnits
from dreamference.admin.jobs import AdminJobs

JOB = "0123456789abcdef"
UNIT = f"ragon-admin-job@{JOB}.service"


@pytest.fixture
def manager(monkeypatch):
    """Records each command; `answers` maps a sub-command to its `(code, stdout)`."""
    calls: list[list[str]] = []
    answers: dict[str, tuple[int, str]] = {}

    def run(cls, command):
        calls.append(list(command))
        code, output = answers.get(
            command[0] if command[0] == "powershell" else command[1], (0, "")
        )
        return subprocess.CompletedProcess(command, code, output, "")

    monkeypatch.setattr(NativeJobUnits, "run", classmethod(run))
    monkeypatch.setattr(NativeJobUnits, "admin_bin", "")
    monkeypatch.setattr(os, "getuid", lambda: 501, raising=False)
    return calls, answers


def _on(monkeypatch, platform: str) -> None:
    monkeypatch.setattr(NativeJobUnits, "platform", classmethod(lambda cls: platform))
    AdminJobs.install_unit("/opt/ragon/bin/ragon-admin")
    AdminJobs.job_dir(JOB).mkdir(parents=True, exist_ok=True)


def _state(answer: str, platform: str) -> str:
    assert AdminJobs.systemctl(["is-active", UNIT]).stdout == answer, platform
    return AdminJobs.unit_state(JOB)


def test_launchd_starts_stops_and_reads_a_job(monkeypatch, manager):
    calls, answers = manager
    _on(monkeypatch, "darwin")
    assert AdminJobs.systemctl(["start", "--no-block", UNIT]).returncode == 0
    definition = AdminJobs.job_dir(JOB) / "launchd.plist"
    assert plistlib.loads(definition.read_bytes())["ProgramArguments"] == [
        "/opt/ragon/bin/ragon-admin",
        "admin-exec",
        "--job",
        JOB,
    ]
    assert calls == [["launchctl", "bootstrap", "user/501", str(definition)]]
    for printed, answer in (
        ("\tstate = running\n\tlast exit code = (never exited)\n", "active"),
        ("\tstate = spawn scheduled\n\tlast exit code = (never exited)\n", "active"),
        ("\tstate = not running\n\tlast exit code = 0\n", "inactive"),
        ("\tstate = not running\n\tlast exit code = 1\n", "failed"),
    ):
        answers["print"] = (0, printed)
        _state(answer, "darwin")
    answers["print"] = (113, "")
    assert _state("inactive", "darwin") == "gone"
    answers["print"] = (5, "")
    assert _state("", "darwin") == "unknown"
    calls.clear()
    AdminJobs.systemctl(["stop", "--no-block", UNIT])
    assert calls == [["launchctl", "bootout", f"user/501/ai.ragon.admin-job.{JOB}"]]


def test_a_launchd_job_past_the_run_time_limit_is_removed(monkeypatch, manager):
    calls, answers = manager
    _on(monkeypatch, "darwin")
    AdminJobs.systemctl(["start", UNIT])
    old = time.time() - 28801
    os.utime(AdminJobs.job_dir(JOB) / "launchd.plist", (old, old))
    answers["print"] = (0, "\tstate = running\n")
    assert _state("failed", "darwin") == "failed"
    assert calls[-2][1] == "print" and calls[-1][1] == "bootout"


def test_task_scheduler_starts_stops_and_reads_a_job(monkeypatch, manager):
    calls, answers = manager
    _on(monkeypatch, "win32")
    assert AdminJobs.systemctl(["start", "--no-block", UNIT]).returncode == 0
    definition = AdminJobs.job_dir(JOB) / "task.xml"
    text = definition.read_text(encoding="utf-16")
    assert "<Command>/opt/ragon/bin/ragon-admin</Command>" in text
    assert f"<Arguments>admin-exec --job {JOB}</Arguments>" in text
    assert "<ExecutionTimeLimit>PT28800S</ExecutionTimeLimit>" in text
    assert [call[1] for call in calls] == ["/Create", "/Run"]
    for printed, answer in (
        ("Running 267009", "active"),
        ("Queued 267011", "active"),
        ("Ready 267011", "active"),
        ("Ready 0", "inactive"),
        ("Ready 267014", "inactive"),
        ("Ready 1", "failed"),
        ("Absent", "inactive"),
        ("", ""),
    ):
        answers["powershell"] = (0, printed)
        _state(answer, "win32")
    calls.clear()
    AdminJobs.systemctl(["stop", "--no-block", UNIT])
    assert [call[1] for call in calls] == ["/End", "/Delete"]


def test_a_definition_the_manager_refuses_is_not_run(monkeypatch, manager):
    calls, answers = manager
    _on(monkeypatch, "win32")
    answers["/Create"] = (1, "")
    assert AdminJobs.systemctl(["start", UNIT]).returncode == 1
    assert [call[1] for call in calls] == ["/Create"]


def test_a_name_that_is_no_job_unit_reaches_no_command(monkeypatch, manager):
    calls, _ = manager
    _on(monkeypatch, "win32")
    for unit in ("other.service", "ragon-admin-job@a'b.service"):
        assert NativeJobUnits.control(["start", unit], Path("unused")).returncode == 1
    assert calls == []


def test_the_log_of_both_pipes_is_drained_without_select_on_windows(monkeypatch):
    monkeypatch.setattr(NativeJobUnits, "platform", classmethod(lambda cls: "win32"))
    lines: list[str] = []
    monkeypatch.setattr(
        AdminJobs, "_append_log", classmethod(lambda cls, job, new, hidden=None: lines.extend(new))
    )
    pipes = [os.pipe(), os.pipe()]
    for (_, write_fd), text in zip(pipes, (b"out SECRET-1\n", b"err\n"), strict=True):
        os.write(write_fd, text)
        os.close(write_fd)
    AdminJobs._drain_unit_output([read_fd for read_fd, _ in pipes], JOB, {"token": "SECRET-1"})
    assert sorted(line.split()[0] for line in lines) == ["err", "out"]
    assert "SECRET-1" not in " ".join(lines)
