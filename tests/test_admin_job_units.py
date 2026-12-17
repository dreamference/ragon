"""Job units on launchd and Task Scheduler, against a stand-in for the platform's commands.

The manager's own behaviour is proved on a Mac and a Windows box, not here.
"""

import os
import plistlib
import subprocess
import threading
from pathlib import Path

import pytest

from dreamference.admin.job_units import NativeJobUnits
from dreamference.admin.jobs import AdminJobs
from dreamference.admin.runner import AdminRunner
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_serve import NodeServe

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
            "powershell" if command[0].endswith("powershell.exe") else command[1], (0, "")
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
    assert plistlib.loads(definition.read_bytes())["EnvironmentVariables"] == {
        "HOME": str(Path.home())
    }
    assert calls == [["launchctl", "bootstrap", "user/501", str(definition)]]
    for printed, answer in (
        ("\tstate = running\n\tlast exit code = (never exited)\n", "active"),
        ("\tstate = spawn scheduled\n\tlast exit code = (never exited)\n", "active"),
        ("\tstate = not running\n\tlast exit code = 0\n", "inactive"),
        ("\tstate = not running\n\tlast exit code = 1\n", "failed"),
        # Killed by a signal: never exited, yet not running.
        (
            "\tstate = not running\n\tlast exit code = (never exited)\n"
            "\tlast terminating signal = Killed: 9\n",
            "failed",
        ),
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


def test_a_launchd_job_ends_itself_at_the_run_time_limit(monkeypatch):
    armed: list[tuple] = []

    class Timer:
        def __init__(self, seconds, function, args):
            armed.append((seconds, function, args))

        def start(self):
            pass

    monkeypatch.setattr(threading, "Timer", Timer)
    for platform in ("linux", "win32", "darwin"):
        monkeypatch.setattr(NativeJobUnits, "platform", classmethod(lambda cls, p=platform: p))
        NativeJobUnits.limit_run_time()
    assert armed == [(28800, os._exit, (1,))]


@pytest.mark.parametrize(
    ("platform", "ended", "answer"),
    [
        ("darwin", "print", "\tstate = not running\n\tlast exit code = 0\n"),
        ("win32", "powershell", "Ready 0"),
    ],
)
def test_the_next_start_removes_what_ended_jobs_left(monkeypatch, manager, platform, ended, answer):
    calls, answers = manager
    _on(monkeypatch, platform)
    AdminJobs.systemctl(["start", UNIT])
    answers[ended] = (0, answer)
    calls.clear()
    second = "fedcba9876543210"
    AdminJobs.job_dir(second).mkdir(parents=True, exist_ok=True)
    AdminJobs.systemctl(["start", f"ragon-admin-job@{second}.service"])
    removed = "bootout" if platform == "darwin" else "/Delete"
    assert any(call[1] == removed and JOB in " ".join(call) for call in calls)
    assert not list(AdminJobs.job_dir(JOB).glob("*.plist")) + list(
        AdminJobs.job_dir(JOB).glob("task.xml")
    )


@pytest.mark.parametrize(("platform", "registers"), [("darwin", "bootstrap"), ("win32", "/Create")])
def test_a_job_start_reaches_the_platform_manager(monkeypatch, manager, platform, registers):
    """The path behind the node's "long actions need Linux" gate, which stays until a box proof."""
    calls, _ = manager
    refused = AdminRunner.run(
        {"op": "job.start", "node": "n", "action": "storage.clean"}, platform=platform
    )
    assert refused["ok"] is False
    monkeypatch.setattr(NodeServe, "admin_jobs_supported", classmethod(lambda cls, given: True))
    node = "11111111-1111-4111-8111-111111111111"
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: node))
    monkeypatch.setattr(NodeServe, "admin_executable", classmethod(lambda cls: "/opt/ragon-admin"))
    monkeypatch.setattr(NativeJobUnits, "platform", classmethod(lambda cls: platform))
    answer = AdminRunner.run(
        {
            "op": "job.start",
            "node": node,
            "requestKey": "a" * 64,
            "action": "storage.clean",
            "inputs": {"node": node, "kind": "caches"},
            "admin": {"id": "u1", "username": "admin"},
        },
        platform=platform,
        airgapped=False,
    )
    assert answer["ok"] is True, answer
    assert answer["record"]["state"] == "queued"
    assert registers in [call[1] for call in calls]


def test_task_scheduler_starts_stops_and_reads_a_job(monkeypatch, manager):
    calls, answers = manager
    _on(monkeypatch, "win32")
    assert AdminJobs.systemctl(["start", "--no-block", UNIT]).returncode == 0
    definition = AdminJobs.job_dir(JOB) / "task.xml"
    text = definition.read_text(encoding="utf-16")
    assert "<Command>/opt/ragon/bin/ragon-admin</Command>" in text
    assert f"<Arguments>admin-exec --job {JOB}</Arguments>" in text
    assert "<ExecutionTimeLimit>PT28800S</ExecutionTimeLimit>" in text
    assert "<LogonType>S4U</LogonType>" in text
    assert "InteractiveToken" not in text
    assert "<UserId>" not in text  # the calling account: no cross-account registration
    assert all(
        call[0].lower().endswith(("schtasks.exe", "powershell.exe")) and "System32" in call[0]
        for call in calls
    )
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
    answers["powershell"] = (0, "Ready 267014")
    AdminJobs.systemctl(["stop", "--no-block", UNIT])
    assert [call[1] for call in calls] == ["/End", "-NoProfile", "/Delete"]


def test_a_stop_waits_for_the_task_to_leave_running(monkeypatch, manager):
    calls, _ = manager
    _on(monkeypatch, "win32")
    states = iter(["Running", "Queued", "Ready"])
    monkeypatch.setattr(NativeJobUnits, "_task_state_name", classmethod(lambda c, n: next(states)))
    monkeypatch.setattr("dreamference.admin.job_units.STOP_POLL_SECONDS", 0)
    assert AdminJobs.systemctl(["stop", "--no-block", UNIT]).returncode == 0
    assert [call[1] for call in calls] == ["/End", "/Delete"]


@pytest.mark.parametrize(
    ("platform", "failed", "key"),
    [
        ("darwin", "\tstate = not running\n\tlast exit code = 1\n", "print"),
        ("win32", "Ready 1", "powershell"),
    ],
)
def test_reading_a_failed_unit_removes_nothing(monkeypatch, manager, platform, failed, key):
    """status(), holds_node() and interrupt() each read it: all three must see `failed`."""
    calls, answers = manager
    _on(monkeypatch, platform)
    answers[key] = (0, failed)
    for _ in range(3):
        assert _state("failed", platform) == "failed"
    removers = ("bootout", "/Delete")
    assert not [call for call in calls if call[1] in removers]


def test_a_stop_keeps_the_task_while_its_process_runs(monkeypatch, manager):
    calls, answers = manager
    monkeypatch.setattr("dreamference.admin.job_units.STOP_WAIT_SECONDS", 0)
    _on(monkeypatch, "win32")
    answers["/End"] = (1, "")
    for state in ("Running 267009", "", "Queued 0"):
        calls.clear()
        answers["powershell"] = (0, state)
        assert AdminJobs.systemctl(["stop", UNIT]).returncode == 1
        assert "/Delete" not in [call[1] for call in calls]


def test_a_task_that_cannot_be_run_is_deleted(monkeypatch, manager):
    calls, answers = manager
    _on(monkeypatch, "win32")
    answers["/Run"] = (1, "")
    assert AdminJobs.systemctl(["start", UNIT]).returncode == 1
    assert [call[1] for call in calls] == ["/Create", "/Run", "/Delete"]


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
