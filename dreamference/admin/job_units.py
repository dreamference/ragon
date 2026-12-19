"""Job units where there is no systemd: launchd on macOS, Task Scheduler on Windows.

`AdminJobs` speaks to its service manager in `systemctl --user` words (`start`, `stop`, `is-active`
of `ragon-admin-job@<id>.service`); `NativeJobUnits.control` answers the same words from the
platform's own manager, so that the job outlives the request that asked for it on every node.
"""

import os
import plistlib
import subprocess
import sys
import threading
from collections.abc import Sequence
from pathlib import Path
from typing import ClassVar, Final
from xml.sax.saxutils import escape

MACOS: Final[str] = "darwin"
WINDOWS: Final[str] = "win32"
# The Linux unit's `RuntimeMaxSec`.
RUNTIME_MAX_SECONDS: Final[int] = 28800
PLIST_FILE: Final[str] = "launchd.plist"
TASK_FILE: Final[str] = "task.xml"
LAUNCHD_PREFIX: Final[str] = "ai.ragon.admin-job."
TASK_PREFIX: Final[str] = "RagonAdminJob-"
# The `systemctl` words answered here, and the states the two managers report.
RELOAD: Final[str] = "daemon-reload"
START: Final[str] = "start"
STOP: Final[str] = "stop"
IS_ACTIVE: Final[str] = "is-active"
ENDED: Final[tuple[str, ...]] = ("inactive", "failed")
RUNNING: Final[str] = "running"
CLEAN_EXIT: Final[str] = "0"
TASK_ABSENT: Final[str] = "Absent"
TASK_READY: Final[str] = "Ready"
TASK_STATES: Final[tuple[str, ...]] = (TASK_ABSENT, TASK_READY, "Running", "Queued")
# `launchctl print` exits with this when the domain holds no such service.
LAUNCHD_ABSENT: Final[int] = 113
# Task Scheduler's last results: running, not yet run, ended by a stop.
TASK_PENDING: Final[tuple[str, ...]] = ("267009", "267011")
TASK_STOPPED: Final[str] = "267014"
# The node service's own virtual account: a task of its own runs logged off (S4U), with nobody signed in.
TASK_USER: Final[str] = "NT SERVICE\\ragon-node"
TASK_LIVE: Final[tuple[str, ...]] = ("Running", "Queued")
SIGNAL_FIELD: Final[str] = "last terminating signal"

TASK_XML: Final[str] = """<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>S4U</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <ExecutionTimeLimit>PT{seconds}S</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
      <Arguments>admin-exec --job {job}</Arguments>
    </Exec>
  </Actions>
</Task>
"""


class NativeJobUnits:
    """The `systemctl --user` words `AdminJobs` uses, on launchd and Task Scheduler."""

    admin_bin: ClassVar[str] = ""

    @classmethod
    def platform(cls) -> str:
        """Returns: str: `sys.platform` (one place for tests to change)."""
        return sys.platform

    @classmethod
    def needed(cls) -> bool:
        """Returns: bool: True where the job units are not systemd's."""
        return cls.platform() in (MACOS, WINDOWS)

    @classmethod
    def run(cls, command: Sequence[str]) -> subprocess.CompletedProcess:
        """Args: command: The service manager's command line.

        Returns:
            CompletedProcess: Its outcome, text mode.
        """
        return subprocess.run(
            list(command), capture_output=True, text=True, errors="replace", check=False
        )

    @classmethod
    def control(cls, arguments: Sequence[str], jobs_dir: Path) -> subprocess.CompletedProcess:
        """Answers one `systemctl --user` call about a job unit.

        Args:
            arguments: `daemon-reload`, or `start`, `stop` or `is-active` and the unit's name
                (`--no-block` is accepted and is how every call behaves).
            jobs_dir: The job store, which keeps each job's definition beside its record.

        Returns:
            CompletedProcess: As `systemctl` would answer: `is-active` prints `active`, `inactive`,
            `failed`, or nothing when the manager gave no answer.
        """
        verb = arguments[0]
        if verb == RELOAD:
            return cls._answer(0)
        job = arguments[-1].partition("@")[2].removesuffix(".service")
        if not job.isalnum():
            return cls._answer(1, error=f"not a job unit: {arguments[-1]!r}")
        if verb == START:
            cls._sweep(jobs_dir, job)
        return cls._ask(verb, job, jobs_dir)

    @classmethod
    def _ask(cls, verb: str, job: str, jobs_dir: Path) -> subprocess.CompletedProcess:
        if cls.platform() == MACOS:
            return cls._launchd(verb, job, jobs_dir / job / PLIST_FILE)
        return cls._task(verb, job, jobs_dir / job / TASK_FILE)

    @classmethod
    def _sweep(cls, jobs_dir: Path, starting: str) -> None:
        """Removes the services and tasks of jobs that ended: nothing asks about those again."""
        definition = PLIST_FILE if cls.platform() == MACOS else TASK_FILE
        for path in jobs_dir.glob(f"*/{definition}"):
            job = path.parent.name
            if job == starting or not job.isalnum():
                continue
            # `inactive` and `failed` have just removed it; no answer keeps it for the next time.
            if cls._ask(IS_ACTIVE, job, jobs_dir).stdout in ENDED:
                path.unlink(missing_ok=True)

    @classmethod
    def limit_run_time(cls) -> None:
        """Ends this job process after the run time limit, where the manager has none (launchd).

        launchd then ends the rest of the job's process group, and reports the job failed.
        """
        if cls.platform() != MACOS:
            return
        timer = threading.Timer(RUNTIME_MAX_SECONDS, os._exit, (1,))
        timer.daemon = True
        timer.start()

    @staticmethod
    def _answer(code: int, output: str = "", error: str = "") -> subprocess.CompletedProcess:
        return subprocess.CompletedProcess([], code, output, error)

    @staticmethod
    def _console_owner() -> int | None:
        try:
            return os.stat("/dev/console").st_uid
        except OSError:
            return None

    @classmethod
    def _launchd_domain(cls) -> str:
        """The launchd domain for this user's job units.

        With a console login the user domain answers `bootstrap` with "5: Input/output error" (macOS 12),
        so the login's `gui` domain is used; with none, the `user` domain is all there is.
        """
        uid = os.getuid()
        return f"gui/{uid}" if cls._console_owner() == uid else f"user/{uid}"

    @classmethod
    def _launchd(cls, verb: str, job: str, definition: Path) -> subprocess.CompletedProcess:
        domain = cls._launchd_domain()
        label = LAUNCHD_PREFIX + job
        service = f"{domain}/{label}"
        if verb == START:
            definition.write_bytes(
                plistlib.dumps(
                    {
                        "Label": label,
                        "ProgramArguments": [cls.admin_bin, "admin-exec", "--job", job],
                        "RunAtLoad": True,
                        "KeepAlive": False,
                        "Nice": 5,
                        # A daemon's job has no login environment of its own.
                        "EnvironmentVariables": {"HOME": str(Path.home())},
                    }
                )
            )
            return cls.run(["launchctl", "bootstrap", domain, str(definition)])
        if verb == STOP:
            return cls.run(["launchctl", "bootout", service])
        printed = cls.run(["launchctl", "print", service])
        if printed.returncode == LAUNCHD_ABSENT:
            return cls._answer(3, "inactive")
        if printed.returncode != 0:
            return cls._answer(1, error=printed.stderr)
        fields: dict[str, str] = {}
        for line in printed.stdout.splitlines():
            name, separator, value = line.strip().partition(" = ")
            if separator:
                fields.setdefault(name, value)
        ended = fields.get("last exit code", "(never exited)")
        killed = SIGNAL_FIELD in fields
        if fields.get("state") == RUNNING or (ended.startswith("(") and not killed):
            return cls._answer(0, "active")
        # An ended service stays loaded until it is removed.
        cls.run(["launchctl", "bootout", service])
        return cls._answer(3, "inactive" if ended == CLEAN_EXIT else "failed")

    @classmethod
    def _task(cls, verb: str, job: str, definition: Path) -> subprocess.CompletedProcess:
        name = TASK_PREFIX + job
        if verb == START:
            definition.write_text(
                TASK_XML.format(
                    seconds=RUNTIME_MAX_SECONDS,
                    command=escape(cls.admin_bin),
                    job=job,
                    user=escape(TASK_USER),
                ),
                encoding="utf-16",
            )
            made = cls.run(["schtasks", "/Create", "/TN", name, "/XML", str(definition), "/F"])
            if made.returncode != 0:
                return made
            started = cls.run(["schtasks", "/Run", "/TN", name])
            if started.returncode != 0:
                # A Ready task nobody ran would be reported active for ever.
                cls.run(["schtasks", "/Delete", "/TN", name, "/F"])
            return started
        if verb == STOP:
            ended = cls.run(["schtasks", "/End", "/TN", name])
            # Remove the task, and so release the job's node, only once the process is gone.
            if cls._task_state_name(name) in TASK_LIVE:
                return cls._answer(1, error=ended.stderr or "the task is still running")
            cls.run(["schtasks", "/Delete", "/TN", name, "/F"])
            return cls._answer(0)
        return cls._task_state(name)

    @classmethod
    def _task_state_name(cls, name: str) -> str:
        """Returns: str: The task's state, or `Running` when it cannot be read (keep the hold)."""
        answered = cls._task_query(name)
        state = answered.stdout.strip().partition(" ")[0]
        return state if answered.returncode == 0 and state in TASK_STATES else "Running"

    @classmethod
    def _task_query(cls, name: str) -> subprocess.CompletedProcess:
        return cls.run(
            [
                "powershell",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                f"$t = Get-ScheduledTask -TaskName '{name}' -ErrorAction SilentlyContinue; "
                "if (-not $t) { 'Absent' } else { "
                "'{0} {1}' -f $t.State, ($t | Get-ScheduledTaskInfo).LastTaskResult }",
            ]
        )

    @classmethod
    def _task_state(cls, name: str) -> subprocess.CompletedProcess:
        # The cmdlets answer with enum names; `schtasks /Query` answers in the system's language.
        asked = cls._task_query(name)
        state, _, result = asked.stdout.strip().partition(" ")
        if asked.returncode != 0 or state not in TASK_STATES:
            return cls._answer(1, error=asked.stderr)
        if state == TASK_ABSENT:
            return cls._answer(3, "inactive")
        if state != TASK_READY or result in TASK_PENDING:
            return cls._answer(0, "active")
        cls.run(["schtasks", "/Delete", "/TN", name, "/F"])
        return cls._answer(3, "inactive" if result in (CLEAN_EXIT, TASK_STOPPED) else "failed")
