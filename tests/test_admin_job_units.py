"""Job units on launchd, Task Scheduler and detached processes, against stand-ins for the platform.

The managers' own behaviour is proved on a Mac and a Windows box (the report of the row), not here.
"""

import ctypes
import json
import os
import plistlib
import subprocess
import sys
import threading
import time
import venv
from pathlib import Path
from xml.etree import ElementTree
from xml.sax.saxutils import escape

import pytest

from dreamference.admin import job_units
from dreamference.admin.job_units import NativeJobUnits
from dreamference.admin.jobs import AdminJobs
from dreamference.admin.runner import AdminRunner
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_serve import NodeServe

JOB = "0123456789abcdef"
UNIT = f"ragon-admin-job@{JOB}.service"
SERVICE = '"nt service\\ragon-node","S-1-5-80-1"'
MEMBER = '"box\\member","S-1-5-21-1-2-3-1001"'


def _key(command) -> str:
    for tool in ("powershell", "whoami"):
        if command[0].endswith(f"{tool}.exe"):
            return tool
    if command[:2] == ["launchctl", "print"] and command[2].count("/") == 1:
        return "domain"
    return command[1]


@pytest.fixture
def manager(monkeypatch):
    """Records each command; `answers` maps a sub-command to its `(code, stdout)`."""
    calls: list[list[str]] = []
    answers: dict[str, tuple[int, str]] = {"whoami": (0, SERVICE)}

    def run(cls, command):
        calls.append(list(command))
        code, output = answers.get(_key(command), (0, ""))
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


def _task_defined() -> None:
    """A task this job registered earlier: its definition is beside the record."""
    (AdminJobs.job_dir(JOB) / "task.xml").write_text("<Task/>", encoding="utf-16")


def _verbs(calls) -> list[str]:
    return [_key(call) for call in calls if _key(call) != "whoami"]


@pytest.mark.parametrize(
    ("platform", "name", "who"),
    [
        ("darwin", "launchd.plist", None),
        ("win32", "task.xml", '"nt service\\ragon-node","S-1-5-18"'),
    ],
)
def test_a_definition_that_cannot_be_written_is_an_answer_not_a_crash(
    monkeypatch, manager, platform, name, who
):
    _, answers = manager
    if who:
        answers["whoami"] = (0, who)
    _on(monkeypatch, platform)
    (AdminJobs.job_dir(JOB) / name).mkdir()  # a write to it fails with an OSError
    answered = AdminJobs.systemctl(["start", "--no-block", UNIT])
    assert answered.returncode == 1
    assert answered.stderr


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
    assert calls == [
        ["launchctl", "print", "gui/501"],
        ["launchctl", "bootstrap", "gui/501", str(definition)],
    ]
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
    assert calls[-1] == ["launchctl", "bootout", f"gui/501/ai.ragon.admin-job.{JOB}"]


def test_launchd_falls_back_to_the_user_domain_without_a_login(monkeypatch, manager):
    calls, answers = manager
    _on(monkeypatch, "darwin")
    answers["domain"] = (113, "")
    AdminJobs.systemctl(["start", "--no-block", UNIT])
    definition = AdminJobs.job_dir(JOB) / "launchd.plist"
    assert calls[-1] == ["launchctl", "bootstrap", "user/501", str(definition)]
    AdminJobs.systemctl(["stop", "--no-block", UNIT])
    assert calls[-1] == ["launchctl", "bootout", f"user/501/ai.ragon.admin-job.{JOB}"]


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
    # Windows too: a detached job process has no manager to end it.
    assert armed == [(28800, os._exit, (1,))] * 2


@pytest.mark.parametrize(
    ("platform", "ended", "answer"),
    [
        ("darwin", "print", "\tstate = not running\n\tlast exit code = 0\n"),
        ("win32", "powershell", "3 0"),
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


@pytest.mark.parametrize(
    ("platform", "running", "ended", "remover"),
    [
        (
            "darwin",
            "\tstate = running\n\tlast exit code = (never exited)\n",
            "\tstate = not running\n\tlast exit code = 0\n",
            "bootout",
        ),
        ("win32", "4 267009", "3 267014", "/Delete"),
    ],
)
def test_the_prune_removes_the_unit_before_its_folder(
    monkeypatch, manager, platform, running, ended, remover
):
    """A cancelled job's unit may still be stopping: its folder (the definition) stays till it ends."""
    calls, answers = manager
    _on(monkeypatch, platform)
    record = AdminJobs.create("n", "storage.clean", {}, {"id": "u1", "username": "a"}, (), True)
    job = record["id"]
    AdminJobs.systemctl(["start", f"ragon-admin-job@{job}.service"])
    key = "print" if platform == "darwin" else "powershell"
    answers[key] = (0, running)
    monkeypatch.setattr("dreamference.admin.job_units.STOP_WAIT_SECONDS", 0)
    AdminJobs.cancel(job, {"id": "u1", "username": "a"})
    monkeypatch.setattr("dreamference.admin.jobs.KEEP_JOBS", 0)
    calls.clear()
    assert job not in AdminJobs.prune()
    assert AdminJobs.job_dir(job).is_dir()
    assert remover not in [call[1] for call in calls]
    answers[key] = (0, ended)
    assert job in AdminJobs.prune()
    removed = [n for n, call in enumerate(calls) if call[1] == remover and job in " ".join(call)]
    assert removed, calls
    assert not AdminJobs.job_dir(job).exists()


def test_an_unregistered_unit_keeps_its_definition(monkeypatch, manager):
    """The definition names what to remove: it goes only once the manager holds nothing."""
    _, answers = manager
    _on(monkeypatch, "win32")
    AdminJobs.systemctl(["start", UNIT])
    answers["/Delete"] = (1, "")
    answers["powershell"] = (0, "3 0")
    assert NativeJobUnits.release(JOB, AdminJobs.jobs_dir()) is False
    assert (AdminJobs.job_dir(JOB) / "task.xml").exists()
    answers["powershell"] = (0, "Absent")
    assert NativeJobUnits.release(JOB, AdminJobs.jobs_dir()) is True
    assert not (AdminJobs.job_dir(JOB) / "task.xml").exists()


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
    assert f"<Command>{escape(sys.executable)}</Command>" in text
    assert f"<WorkingDirectory>{escape(str(Path.home()))}</WorkingDirectory>" in text
    arguments = [*job_units.TASK_FLAGS, "-c", job_units.TASK_BOOT, str(Path.home()), JOB]
    assert f"<Arguments>{escape(subprocess.list2cmdline(arguments))}</Arguments>" in text
    assert "<ExecutionTimeLimit>PT28800S</ExecutionTimeLimit>" in text
    # The calling account's own task: no other account, no S4U, no stored password, no elevation.
    for absent in ("<UserId>", "<LogonType>", "HighestAvailable"):
        assert absent not in text
    assert all(
        call[0].lower().endswith(("schtasks.exe", "powershell.exe", "whoami.exe"))
        and "System32" in call[0]
        for call in calls
    )
    assert _verbs(calls) == ["/Create", "/Run", "powershell"]
    for printed, answer in (
        ("4 267009", "active"),
        ("2 267011", "active"),
        ("3 267011", "active"),
        ("3 267009", "active"),
        ("3 0", "inactive"),
        ("3 267014", "inactive"),
        ("3 1", "failed"),
        ("3 2147942402", "failed"),
        ("1 0", "failed"),
        ("Absent", "inactive"),
        ("", ""),
        ("Running 267009", ""),
    ):
        answers["powershell"] = (0, printed)
        _state(answer, "win32")
    answers["powershell"] = (1, "")
    assert _state("", "win32") == "unknown"
    calls.clear()
    answers["powershell"] = (0, "3 267014")
    assert AdminJobs.systemctl(["stop", "--no-block", UNIT]).returncode == 0
    # The stop ends the task and waits; the task is removed by a later start's sweep or the prune.
    assert _verbs(calls) == ["/End", "powershell"]


def test_the_task_query_reads_numbers_and_tells_absent_from_unreadable():
    query = job_units.TASK_QUERY.format(name="RagonAdminJob-0123456789abcdef")
    assert "Schedule.Service" in query
    assert "Get-ScheduledTask" not in query  # WMI: empty in a session that may not read it
    assert "-2147024894" in query  # 0x80070002, the one failure that means "no such task"
    assert "exit 1" in query


def test_a_stop_waits_for_the_task_to_leave_running(monkeypatch, manager):
    calls, _ = manager
    _on(monkeypatch, "win32")
    _task_defined()
    states = iter([("4", "267009"), ("2", "267011"), ("3", "267014")])
    monkeypatch.setattr(NativeJobUnits, "_task_read", classmethod(lambda c, n: next(states)))
    monkeypatch.setattr("dreamference.admin.job_units.POLL_SECONDS", 0)
    assert AdminJobs.systemctl(["stop", "--no-block", UNIT]).returncode == 0
    assert _verbs(calls) == ["/End"]


@pytest.mark.parametrize(
    ("platform", "failed", "key"),
    [
        ("darwin", "\tstate = not running\n\tlast exit code = 1\n", "print"),
        ("win32", "3 1", "powershell"),
    ],
)
def test_reading_a_failed_unit_removes_nothing(monkeypatch, manager, platform, failed, key):
    """status(), holds_node() and interrupt() each read it: all three must see `failed`."""
    calls, answers = manager
    _on(monkeypatch, platform)
    if platform == "win32":
        _task_defined()
    answers[key] = (0, failed)
    for _ in range(3):
        assert _state("failed", platform) == "failed"
    removers = ("bootout", "/Delete")
    assert not [call for call in calls if call[1] in removers]


def test_a_stop_keeps_the_task_while_its_process_runs(monkeypatch, manager):
    calls, answers = manager
    monkeypatch.setattr("dreamference.admin.job_units.STOP_WAIT_SECONDS", 0)
    _on(monkeypatch, "win32")
    _task_defined()
    answers["/End"] = (1, "")
    for state in ("4 267009", "", "2 0"):
        calls.clear()
        answers["powershell"] = (0, state)
        assert AdminJobs.systemctl(["stop", UNIT]).returncode == 1
        assert "/Delete" not in _verbs(calls)


def test_a_task_that_cannot_be_run_is_deleted(monkeypatch, manager):
    calls, answers = manager
    _on(monkeypatch, "win32")
    answers["/Run"] = (1, "")
    assert AdminJobs.systemctl(["start", UNIT]).returncode == 1
    assert _verbs(calls) == ["/Create", "/Run", "/Delete"]


def test_a_task_that_never_starts_is_deleted_and_the_start_fails(monkeypatch, manager):
    """A principal that runs only while someone is signed in stays "not yet run" for ever."""
    calls, answers = manager
    monkeypatch.setattr("dreamference.admin.job_units.START_WAIT_SECONDS", 0)
    _on(monkeypatch, "win32")
    answers["powershell"] = (0, "3 267011")
    answered = AdminJobs.systemctl(["start", UNIT])
    assert answered.returncode == 1
    assert "did not start" in answered.stderr
    assert _verbs(calls) == ["/Create", "/Run", "powershell", "/Delete"]


def test_a_task_left_unrun_by_a_dead_caller_ends_after_the_grace(monkeypatch, manager):
    """Created but never run (the caller died between the two): the job must not hold the node."""
    calls, answers = manager
    _on(monkeypatch, "win32")
    _task_defined()
    answers["powershell"] = (0, "3 267011")
    # Just registered: the Task Scheduler may still be about to start it.
    assert _state("active", "win32") == "active"
    definition = AdminJobs.job_dir(JOB) / "task.xml"
    long_ago = time.time() - 600
    os.utime(definition, (long_ago, long_ago))
    assert _state("failed", "win32") == "failed"
    assert "/Delete" not in _verbs(calls)
    assert NativeJobUnits.release(JOB, definition.parent.parent, wait=0)
    assert _verbs(calls)[-1] == "/Delete"
    assert not definition.exists()


def test_a_definition_the_manager_refuses_is_not_run(monkeypatch, manager):
    calls, answers = manager
    _on(monkeypatch, "win32")
    answers["/Create"] = (1, "")
    assert AdminJobs.systemctl(["start", UNIT]).returncode == 1
    assert _verbs(calls) == ["/Create"]


def test_a_task_runs_the_job_with_the_callers_home(tmp_path):
    """The node service's job store is under the node home, not under the task's profile.

    The node home is also the task's working folder: a package there is never imported.
    """
    stub = tmp_path / "stub" / "dreamference"
    stub.mkdir(parents=True)
    (stub / "__init__.py").write_text("", encoding="utf-8")
    (stub / "cli.py").write_text(
        "import json, os, sys\nfrom pathlib import Path\n"
        "def main():\n"
        "    print(json.dumps([os.environ['HOME'], os.environ['USERPROFILE'], str(Path.home()),"
        " sys.argv, sys.flags.utf8_mode, os.environ['PYTHONUTF8']]))\n",
        encoding="utf-8",
    )
    home = tmp_path / "node home"
    decoy = home / "dreamference"
    decoy.mkdir(parents=True)
    (decoy / "__init__.py").write_text(
        "raise SystemExit('the node home is on sys.path')\n", encoding="utf-8"
    )
    command = [sys.executable, *job_units.TASK_FLAGS, "-c", job_units.TASK_BOOT, str(home), JOB]
    env = {**os.environ, "PYTHONPATH": str(stub.parent), "HOME": "/profile", "USERPROFILE": "x"}
    env.pop("PYTHONUTF8", None)
    ran = subprocess.run(command, cwd=home, env=env, capture_output=True, text=True, check=True)
    assert json.loads(ran.stdout) == [
        str(home),
        str(home),
        str(home),
        ["ragon-admin", "admin-exec", "--job", JOB],
        1,
        "1",
    ]


def test_a_job_without_a_definition_never_reached_the_manager(monkeypatch, manager):
    calls, _ = manager
    _on(monkeypatch, "win32")
    assert _state("inactive", "win32") == "gone"
    assert AdminJobs.systemctl(["stop", UNIT]).returncode == 0
    assert calls == []


def test_a_name_that_is_no_job_unit_reaches_no_command(monkeypatch, manager):
    calls, _ = manager
    _on(monkeypatch, "win32")
    for unit in ("other.service", "ragon-admin-job@a'b.service"):
        assert NativeJobUnits.control(["start", unit], Path("unused")).returncode == 1
    assert calls == []


@pytest.mark.parametrize(
    ("sid", "service"),
    [
        ("S-1-5-80-1-2-3-4-5", True),
        ("S-1-5-18", True),
        ("S-1-5-19", True),
        ("S-1-5-20", True),
        ("S-1-5-21-1-2-3-1001", False),
        ("", False),
    ],
)
def test_only_a_service_identity_registers_a_task(monkeypatch, manager, sid, service):
    _, answers = manager
    answers["whoami"] = (0, f'"some\\account","{sid}"')
    assert NativeJobUnits.service_identity() is service


# -- a member reached over SSH: a detached process ------------------------------------------


@pytest.fixture
def member(monkeypatch, manager):
    """A plain account: the job is a process; `process` holds what the stand-ins answer."""
    calls, answers = manager
    answers["whoami"] = (0, MEMBER)
    process: dict = {"running": True, "stops": True, "spawned": [], "stopped": []}

    def spawn(cls, command):
        if isinstance(process.get("spawn"), OSError):
            raise process["spawn"]
        process["spawned"].append(list(command))
        return 4242, 777

    monkeypatch.setattr(NativeJobUnits, "spawn", classmethod(spawn))
    monkeypatch.setattr(
        NativeJobUnits, "process_running", classmethod(lambda cls, pid, at: process["running"])
    )

    def stop(cls, pid, at, seconds):
        process["stopped"].append((pid, at, seconds))
        return process["stops"]

    monkeypatch.setattr(NativeJobUnits, "process_stop", classmethod(stop))
    _on(monkeypatch, "win32")
    return calls, process


def test_a_member_job_is_a_detached_process(member):
    calls, process = member
    assert AdminJobs.systemctl(["start", "--no-block", UNIT]).returncode == 0
    assert process["spawned"] == [
        [sys.executable, *job_units.TASK_FLAGS, "-c", job_units.TASK_BOOT, str(Path.home()), JOB]
    ]
    definition = AdminJobs.job_dir(JOB) / "process.json"
    assert json.loads(definition.read_text(encoding="utf-8")) == {"pid": 4242, "created": 777}
    assert not (AdminJobs.job_dir(JOB) / "task.xml").exists()
    assert _verbs(calls) == []  # no task: it would run only while the member is signed in
    assert _state("active", "win32") == "active"
    process["running"] = None
    assert _state("", "win32") == "unknown"
    process["running"] = False
    # Gone while its record is open: it died, so a queued job is stale without the grace.
    assert _state("failed", "win32") == "failed"
    assert definition.exists()  # a read removes nothing
    assert AdminJobs.systemctl(["stop", "--no-block", UNIT]).returncode == 0
    assert process["stopped"] == [(4242, 777, 10.0)]
    process["stops"] = False
    assert AdminJobs.systemctl(["stop", UNIT]).returncode == 1


def test_a_member_job_that_cannot_start_leaves_no_definition(member):
    _, process = member
    process["spawn"] = OSError("Access is denied")
    answered = AdminJobs.systemctl(["start", UNIT])
    assert answered.returncode == 1
    assert "Access is denied" in answered.stderr
    assert not (AdminJobs.job_dir(JOB) / "process.json").exists()
    assert _state("inactive", "win32") == "gone"


def test_a_member_job_whose_definition_cannot_be_written_is_stopped(member):
    _, process = member
    (AdminJobs.job_dir(JOB) / "process.json").mkdir()  # a write to it fails with an OSError
    answered = AdminJobs.systemctl(["start", UNIT])
    assert answered.returncode == 1
    assert process["stopped"] and process["stopped"][0][:2] == (4242, 777)  # no orphan left


def test_an_unreadable_process_definition_keeps_the_hold(member):
    (AdminJobs.job_dir(JOB) / "process.json").write_text("{", encoding="utf-8")
    assert _state("", "win32") == "unknown"
    assert AdminJobs.systemctl(["stop", UNIT]).returncode == 1


def test_a_member_job_that_ended_is_pruned_with_its_definition(member, monkeypatch):
    _, process = member
    record = AdminJobs.create("n", "storage.clean", {}, {"id": "u1", "username": "a"}, (), True)
    job = record["id"]
    AdminJobs.systemctl(["start", f"ragon-admin-job@{job}.service"])
    AdminJobs.finish(job, "done")
    monkeypatch.setattr("dreamference.admin.jobs.KEEP_JOBS", 0)
    monkeypatch.setattr(job_units, "RELEASE_WAIT_SECONDS", 0.0)
    process["running"] = True
    assert AdminJobs.prune() == []  # a record that says done, a process that still runs
    process["running"] = False
    assert AdminJobs.prune() == [job]
    assert not AdminJobs.job_dir(job).exists()


def test_spawn_runs_the_interpreter_in_the_callers_home(monkeypatch):
    popen_calls: list[tuple[list[str], dict]] = []

    class _Child:
        pid = 5150

    def fake_popen(command, **kwargs):
        popen_calls.append((list(command), kwargs))
        return _Child()

    _on(monkeypatch, "win32")
    AdminJobs.install_unit(r"C:\Program Files\Ragon\venv\Scripts\ragon-admin.exe")
    monkeypatch.setattr(NativeJobUnits, "service_identity", classmethod(lambda cls: False))
    monkeypatch.setattr(subprocess, "Popen", fake_popen)
    monkeypatch.setattr(NativeJobUnits, "process_created", classmethod(lambda cls, pid: 999))
    assert AdminJobs.systemctl(["start", UNIT]).returncode == 0
    assert len(popen_calls) == 1
    command, kwargs = popen_calls[0]
    assert command == [
        sys.executable,
        *job_units.TASK_FLAGS,
        "-c",
        job_units.TASK_BOOT,
        str(Path.home()),
        JOB,
    ]
    assert kwargs["cwd"] == Path.home()
    assert kwargs["close_fds"] is True
    assert kwargs["creationflags"] == (
        job_units.DETACHED_PROCESS
        | job_units.CREATE_NEW_PROCESS_GROUP
        | job_units.CREATE_BREAKAWAY_FROM_JOB
    )


def _write_windows_tree_stub(tmp_path: Path, ready: Path) -> Path:
    stub = tmp_path / "stub" / "dreamference"
    stub.mkdir(parents=True)
    (stub / "__init__.py").write_text("", encoding="utf-8")
    unit_file = Path(job_units.__file__).resolve()
    (stub / "cli.py").write_text(
        "import importlib.util, json, os, subprocess, sys, time\n"
        f"spec = importlib.util.spec_from_file_location('real_ju', r'{unit_file}')\n"
        "mod = importlib.util.module_from_spec(spec); spec.loader.exec_module(mod)\n"
        "def main():\n"
        "    assert mod.NativeJobUnits.contain_children() is True\n"
        "    c = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])\n"
        "    created = mod.NativeJobUnits.process_created(c.pid)\n"
        # Renamed into place: the test reads the file the moment it exists, and a file opened
        # for writing exists before anything is in it.
        f"    staging = r'{ready}' + '.tmp'\n"
        f"    with open(staging, 'w', encoding='utf-8') as handle:\n"
        "        handle.write(json.dumps([c.pid, created]))\n"
        f"    os.replace(staging, r'{ready}')\n"
        "    time.sleep(60)\n",
        encoding="utf-8",
    )
    return stub.parent


@pytest.mark.skipif(sys.platform != "win32", reason="Windows Job Object and process_stop")
def test_windows_process_stop_ends_the_job_and_its_child_tree(monkeypatch, tmp_path):
    venv_dir = tmp_path / "venv"
    venv.create(venv_dir, with_pip=False)
    ready = tmp_path / "ready.json"
    stub_root = _write_windows_tree_stub(tmp_path, ready)
    monkeypatch.setenv("PYTHONPATH", str(stub_root))
    monkeypatch.setattr(sys, "executable", str(venv_dir / "Scripts" / "python.exe"))
    monkeypatch.setattr(NativeJobUnits, "service_identity", classmethod(lambda cls: False))
    AdminJobs.install_unit(str(venv_dir / "Scripts" / "ragon-admin.exe"))
    AdminJobs.job_dir(JOB).mkdir(parents=True, exist_ok=True)
    started = AdminJobs.systemctl(["start", UNIT])
    if started.returncode != 0 and "Access is denied" in started.stderr:
        # CI runners whose outer Job Object forbids breakaway still allow nested Job Objects.
        monkeypatch.setattr(job_units, "CREATE_BREAKAWAY_FROM_JOB", 0)
        started = AdminJobs.systemctl(["start", UNIT])
    assert started.returncode == 0, started.stderr
    try:
        deadline = time.monotonic() + 10.0
        while not ready.exists() and time.monotonic() < deadline:
            time.sleep(0.1)
        child_pid, child_created = json.loads(ready.read_text(encoding="utf-8"))
        assert AdminJobs.systemctl(["is-active", UNIT]).stdout == "active"
        assert NativeJobUnits.process_running(child_pid, child_created) is True
        assert AdminJobs.systemctl(["stop", UNIT]).returncode == 0
        assert AdminJobs.systemctl(["is-active", UNIT]).stdout == "failed"
        assert NativeJobUnits.process_running(child_pid, child_created) is False
    finally:
        AdminJobs.systemctl(["stop", UNIT])


# -- kernel32: every call typed --------------------------------------------------------------


class _Function:
    """A kernel32 function that refuses to be called before its types are declared."""

    def __init__(self, name, kernel):
        self.name, self.kernel = name, kernel

    def __call__(self, *arguments):
        assert self.argtypes is not None and self.restype is not None, self.name
        assert len(arguments) == len(self.argtypes), self.name
        self.kernel.called.append(self.name)
        return self.kernel.answers.get(self.name, 1)


class _Kernel:
    def __init__(self):
        self.called: list[str] = []
        # The pseudo-handle of the current process is (HANDLE)-1: 64 bits wide.
        self.answers: dict = {"CreateJobObjectW": 0x1234, "GetCurrentProcess": 2**64 - 1}
        self.functions: dict[str, _Function] = {}

    def __getattr__(self, name):
        if name not in self.functions:
            function = _Function(name, self)
            function.argtypes = None
            function.restype = None
            self.functions[name] = function
        return self.functions[name]


@pytest.fixture
def kernel(monkeypatch):
    fake = _Kernel()
    monkeypatch.setattr(ctypes, "WinDLL", lambda name, use_last_error: fake, raising=False)
    monkeypatch.setattr(NativeJobUnits, "platform", classmethod(lambda cls: "win32"))
    monkeypatch.setattr(NativeJobUnits, "_job_object", None)
    return fake


def test_the_job_joins_a_job_object_that_ends_its_children(kernel):
    assert NativeJobUnits.contain_children() is True
    assert kernel.called == [
        "CreateJobObjectW",
        "GetCurrentProcess",
        "SetInformationJobObject",
        "AssignProcessToJobObject",
    ] or kernel.called == [
        "CreateJobObjectW",
        "SetInformationJobObject",
        "GetCurrentProcess",
        "AssignProcessToJobObject",
    ]
    for name, (result, arguments) in job_units.KERNEL32.items():
        assert kernel.functions[name].restype is result, name
        assert kernel.functions[name].argtypes == arguments, name
    handle = ctypes.wintypes.HANDLE
    assert job_units.KERNEL32["AssignProcessToJobObject"][1] == (handle, handle)
    assert NativeJobUnits._job_object == 0x1234
    assert NativeJobUnits.contain_children() is True  # once per process
    assert kernel.called.count("CreateJobObjectW") == 1


def test_a_job_object_that_cannot_be_set_is_closed_and_the_job_runs_on(kernel):
    kernel.answers["SetInformationJobObject"] = 0
    assert NativeJobUnits.contain_children() is False
    assert kernel.called[-1] == "CloseHandle"
    assert NativeJobUnits._job_object is None


def test_no_job_object_off_windows(monkeypatch):
    monkeypatch.setattr(NativeJobUnits, "_job_object", None)
    monkeypatch.setattr(NativeJobUnits, "platform", classmethod(lambda cls: "linux"))
    assert NativeJobUnits.contain_children() is False


def _times(kernel, created):
    def fill(*arguments):
        first = arguments[1]
        kernel.called.append("GetProcessTimes")
        first._obj.dwLowDateTime = created & 0xFFFFFFFF
        first._obj.dwHighDateTime = created >> 32
        return 1

    function = kernel.GetProcessTimes
    function.__class__ = type("Times", (_Function,), {"__call__": lambda self, *a: fill(*a)})


@pytest.mark.parametrize(
    ("opened", "created", "code", "running"),
    [
        ((0x10, 0), 2**40 + 5, 259, True),  # its process, still active
        ((0x10, 0), 2**40 + 5, 0, False),  # its process, ended (a handle still open somewhere)
        ((0x10, 0), 99, 259, False),  # another process has the id now
        ((0, 87), 0, 0, False),  # no such process
        ((0, 5), 0, 0, None),  # cannot be told (access denied): keep the hold
    ],
)
def test_a_process_is_known_by_its_id_and_start_time(
    monkeypatch, kernel, opened, created, code, running
):
    opened, error = opened
    kernel.answers["OpenProcess"] = opened
    monkeypatch.setattr(NativeJobUnits, "last_error", staticmethod(lambda: error))
    _times(kernel, created)

    def exit_code(*arguments):
        kernel.called.append("GetExitCodeProcess")
        arguments[1]._obj.value = code
        return 1

    kernel.GetExitCodeProcess.__class__ = type(
        "Exit", (_Function,), {"__call__": lambda self, *a: exit_code(*a)}
    )
    NativeJobUnits.kernel32()
    assert NativeJobUnits.process_running(1234, 2**40 + 5) is running
    if opened:
        assert kernel.called.count("CloseHandle") == 1


@pytest.mark.parametrize(("waited", "stopped"), [(0, True), (258, False)])
def test_a_stop_ends_the_process_and_waits_for_it(monkeypatch, kernel, waited, stopped):
    kernel.answers.update(OpenProcess=0x10, WaitForSingleObject=waited)
    _times(kernel, 7)
    NativeJobUnits.kernel32()
    assert NativeJobUnits.process_stop(1234, 7, 10.0) is stopped
    assert kernel.called[-3:] == ["TerminateProcess", "WaitForSingleObject", "CloseHandle"]


def test_a_stop_of_a_process_that_is_gone_succeeds(monkeypatch, kernel):
    kernel.answers["OpenProcess"] = 0
    monkeypatch.setattr(NativeJobUnits, "last_error", staticmethod(lambda: 87))
    NativeJobUnits.kernel32()
    assert NativeJobUnits.process_stop(1234, 7, 10.0) is True
    assert "TerminateProcess" not in kernel.called


def test_the_worker_lock_needs_no_fchmod(monkeypatch):
    """Windows' os has no fchmod before Python 3.13: the job must still claim its record."""
    AdminJobs.job_dir(JOB).mkdir(parents=True, exist_ok=True)
    monkeypatch.delattr(os, "fchmod", raising=False)
    with AdminJobs.worker_lock(JOB) as held:
        assert held is True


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


def test_windows_unit_output_folds_crlf_even_when_a_chunk_ends_between_the_two(monkeypatch):
    monkeypatch.setattr(os, "name", "nt")
    decoder = AdminJobs._unit_output_decoder()
    text = decoder.decode(b"one\r", final=False) + decoder.decode(b"\ntwo\r\n", final=False)
    assert text + decoder.decode(b"", final=True) == "one\ntwo\n"
    monkeypatch.setattr(os, "name", "posix")
    assert AdminJobs._unit_output_decoder().decode(b"a\r\n") == "a\r\n"


def test_windows_unit_output_scrubs_a_secret_split_across_crlf_chunks(monkeypatch):
    monkeypatch.setattr(os, "name", "nt")
    lines: list[str] = []
    monkeypatch.setattr(
        AdminJobs, "_append_log", classmethod(lambda cls, job, new, hidden=None: lines.extend(new))
    )
    read_fd, write_fd = os.pipe()

    def writer() -> None:
        for chunk in (b"a SECRET-1\r\nb SEC", b"RET-1\r", b"\nlast\r\n"):
            os.write(write_fd, chunk)
            time.sleep(0.05)
        os.close(write_fd)

    thread = threading.Thread(target=writer)
    thread.start()
    AdminJobs._drain_unit_output([read_fd], JOB, {"token": "SECRET-1"})
    thread.join()
    assert lines == ["a <secret>", "b <secret>", "last"]


# -- the XML per caller identity; a release of a job that is still exiting ---------------------

SYSTEM_ACCOUNT = '"nt authority\\system","S-1-5-18"'
LOCAL_SERVICE = '"nt authority\\local service","S-1-5-19"'


@pytest.mark.parametrize(
    ("whoami", "named"),
    [
        (SYSTEM_ACCOUNT, "S-1-5-18"),
        (LOCAL_SERVICE, None),
        (SERVICE, None),
        (MEMBER, None),
    ],
)
def test_a_task_names_only_systems_well_known_sid(monkeypatch, manager, whoami, named):
    _, answers = manager
    answers["whoami"] = (0, whoami)
    _on(monkeypatch, "win32")
    sid = NativeJobUnits.account_sid()
    text = NativeJobUnits.task_definition(JOB, sid)
    assert ("<UserId>S-1-5-18</UserId>" in text) == (named is not None)
    assert text.count("<UserId>") == (named is not None)
    for absent in ("<LogonType>", "HighestAvailable", "<Password>"):
        assert absent not in text
    # Well-formed, with the principal's run level kept.
    root = ElementTree.fromstring(text.replace('encoding="UTF-16"', ""))
    principal = root.find(".//{*}Principal")
    assert principal is not None and principal.findtext("{*}RunLevel") == "LeastPrivilege"


def test_a_system_start_registers_the_task_with_the_sid(monkeypatch, manager):
    _, answers = manager
    answers["whoami"] = (0, SYSTEM_ACCOUNT)
    _on(monkeypatch, "win32")
    assert NativeJobUnits.service_identity() is True
    assert AdminJobs.systemctl(["start", "--no-block", UNIT]).returncode == 0
    text = (AdminJobs.job_dir(JOB) / "task.xml").read_text(encoding="utf-16")
    assert "<UserId>S-1-5-18</UserId>" in text


def test_a_release_waits_for_a_process_that_is_still_exiting(member, monkeypatch):
    monkeypatch.setattr(job_units, "POLL_SECONDS", 0.0)
    AdminJobs.systemctl(["start", UNIT])
    answers = iter([True, True, False])  # the record said done; the interpreter still exits
    monkeypatch.setattr(
        NativeJobUnits, "process_running", classmethod(lambda cls, pid, at: next(answers))
    )
    jobs_dir = AdminJobs.jobs_dir()
    assert NativeJobUnits.release(JOB, jobs_dir) is True
    assert not (AdminJobs.job_dir(JOB) / "process.json").exists()


def test_a_release_gives_up_on_a_process_that_keeps_running(member, monkeypatch):
    monkeypatch.setattr(job_units, "RELEASE_WAIT_SECONDS", 0.0)
    AdminJobs.systemctl(["start", UNIT])
    assert NativeJobUnits.release(JOB, AdminJobs.jobs_dir()) is False
    assert (AdminJobs.job_dir(JOB) / "process.json").exists()


def test_a_start_sweep_does_not_wait_for_a_running_job(member, monkeypatch):
    monkeypatch.setattr(job_units, "RELEASE_WAIT_SECONDS", 3600.0)
    AdminJobs.systemctl(["start", UNIT])
    other = "fedcba9876543210"
    AdminJobs.job_dir(other).mkdir(parents=True)
    assert AdminJobs.systemctl(["start", f"ragon-admin-job@{other}.service"]).returncode == 0
    assert (AdminJobs.job_dir(JOB) / "process.json").exists()  # running: swept past, not waited on


def test_a_member_jobs_definition_is_whole_or_absent(member, monkeypatch):
    """A power loss must not leave a partial `process.json`, which holds the node for ever."""
    _, process = member
    definition = AdminJobs.job_dir(JOB) / "process.json"
    fsync, replace = os.fsync, os.replace
    synced: list[int] = []
    renamed: list[tuple[bool, str]] = []

    def recording_fsync(descriptor):
        synced.append(os.fstat(descriptor).st_ino)
        fsync(descriptor)

    def recording_replace(source, target):
        if Path(target) == definition:
            renamed.append((Path(source).stat().st_ino in synced, Path(source).read_text("utf-8")))
        replace(source, target)

    monkeypatch.setattr(os, "fsync", recording_fsync)
    monkeypatch.setattr(os, "replace", recording_replace)
    assert AdminJobs.systemctl(["start", UNIT]).returncode == 0
    # The whole definition reached the disk before it took the name.
    assert [(durable, json.loads(text)) for durable, text in renamed] == [
        (True, {"pid": 4242, "created": 777})
    ]

    definition.unlink()

    def failing_replace(source, target):
        if Path(target) == definition:
            raise OSError("the disk went away")
        replace(source, target)

    monkeypatch.setattr(os, "replace", failing_replace)
    before = sorted(path.name for path in definition.parent.iterdir())
    assert AdminJobs.systemctl(["start", UNIT]).returncode == 1
    assert process["stopped"][-1][:2] == (4242, 777)
    assert sorted(path.name for path in definition.parent.iterdir()) == before  # nothing left over


@pytest.mark.xfail(strict=True, raises=AssertionError, reason="bug #6764: sweep of a start")
@pytest.mark.parametrize(("platform", "name"), [("darwin", "launchd.plist"), ("win32", "task.xml")])
def test_a_second_start_keeps_the_definition_of_a_start_in_flight(
    monkeypatch, manager, platform, name
):
    """The manager has not heard of the first job yet: its definition is not a leftover."""
    calls, _ = manager
    second = "fedcba9876543210"
    registered: set[str] = set()
    others: list[threading.Thread] = []
    started: dict[str, int] = {}
    definition = AdminJobs.job_dir(JOB) / name

    def start(job):
        unit = f"ragon-admin-job@{job}.service"
        started[job] = AdminJobs.systemctl(["start", unit]).returncode

    def run(cls, command):
        calls.append(list(command))
        key, line = _key(command), " ".join(command)
        code, output = 0, ""
        if key == "whoami":
            output = SERVICE
        elif key in ("/Create", "bootstrap"):
            if JOB in line and not others:
                others.append(threading.Thread(target=start, args=(second,)))
                others[0].start()
                others[0].join(0.5)  # it may finish here, or wait for this start
            registered.update(job for job in (JOB, second) if job in line)
        elif key == "powershell":
            known = any(job in line for job in registered)
            output = "4 267009" if known else "Absent"
        elif key == "print" and command[2].count("/") > 1:
            known = any(job in line for job in registered)
            code, output = (0, "\tstate = running\n") if known else (113, "")
        elif key in ("/Delete", "bootout"):
            code = 0 if any(job in line for job in registered) else 1
        return subprocess.CompletedProcess(command, code, output, "")

    monkeypatch.setattr(NativeJobUnits, "run", classmethod(run))
    _on(monkeypatch, platform)
    AdminJobs.job_dir(second).mkdir(parents=True, exist_ok=True)
    start(JOB)
    others[0].join(30)
    assert started == {JOB: 0, second: 0}
    assert definition.is_file()
