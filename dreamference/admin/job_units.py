r"""Job units where there is no systemd: launchd on macOS, Task Scheduler or a detached process on Windows.

`AdminJobs` speaks to its service manager in `systemctl --user` words (`start`, `stop`, `is-active`
of `ragon-admin-job@<id>.service`); `NativeJobUnits.control` answers the same words from the
platform's own manager, so that the job outlives the request that asked for it on every node.

Windows has two callers and neither is elevated. The node's web server runs as a service identity
(`NT SERVICE\\ragon-node`): it registers a Task Scheduler task as itself, which Task Scheduler runs
with that account's service logon, nobody signed in. A paired member is reached over SSH as a plain
account: a task it registers for itself runs only while it is signed in at the console, and it may
not register one logged off (S4U needs a right it has not), so its job is a process that breaks
away from the SSH session's Job Object (sshd allows that) and is known by its id and start time.
In both, the job process puts itself and its children in a Job Object that kills them all when it
ends, so a stop ends the whole tree.
"""

import contextlib
import ctypes
import json
import os
import plistlib
import subprocess
import sys
import threading
import time
from collections.abc import Callable, Sequence
from ctypes import wintypes
from pathlib import Path, PureWindowsPath
from typing import Any, ClassVar, Final
from xml.sax.saxutils import escape

from dreamference.config.file_lock import FileLock

MACOS: Final[str] = "darwin"
WINDOWS: Final[str] = "win32"
# The Linux unit's `RuntimeMaxSec`.
RUNTIME_MAX_SECONDS: Final[int] = 28800
PLIST_FILE: Final[str] = "launchd.plist"
TASK_FILE: Final[str] = "task.xml"
PROCESS_FILE: Final[str] = "process.json"
# Held in the job store from a start's sweep until the manager has the job.
START_LOCK: Final[str] = ".start.lock"
DEFINITIONS: Final[dict[str, tuple[str, ...]]] = {
    MACOS: (PLIST_FILE,),
    WINDOWS: (TASK_FILE, PROCESS_FILE),
}
LAUNCHD_PREFIX: Final[str] = "ai.ragon.admin-job."
TASK_PREFIX: Final[str] = "RagonAdminJob-"
# The `systemctl` words answered here, and the states the managers report.
RELOAD: Final[str] = "daemon-reload"
START: Final[str] = "start"
STOP: Final[str] = "stop"
IS_ACTIVE: Final[str] = "is-active"
ACTIVE: Final[str] = "active"
INACTIVE: Final[str] = "inactive"
FAILED: Final[str] = "failed"
ENDED: Final[tuple[str, ...]] = (INACTIVE, FAILED)
RUNNING: Final[str] = "running"
CLEAN_EXIT: Final[str] = "0"
# `launchctl print` exits with this when the domain holds no such service.
LAUNCHD_ABSENT: Final[int] = 113
SIGNAL_FIELD: Final[str] = "last terminating signal"
# Task Scheduler's task states (TASK_STATE) and last results, as numbers in every language.
TASK_ABSENT: Final[str] = "Absent"
TASK_DISABLED: Final[str] = "1"
TASK_QUEUED: Final[str] = "2"
TASK_READY: Final[str] = "3"
TASK_RUNNING: Final[str] = "4"
TASK_LIVE: Final[tuple[str, ...]] = (TASK_QUEUED, TASK_RUNNING)
# A stop is over once the task is one of these; one that cannot be read may still run.
TASK_SETTLED: Final[tuple[str, ...]] = (TASK_ABSENT, TASK_READY, TASK_DISABLED)
TASK_NOT_YET_RUN: Final[str] = "267011"
TASK_IS_RUNNING: Final[str] = "267009"
TASK_STOPPED: Final[str] = "267014"
# How long a start waits for the task to leave "not yet run", and a stop for the job to end.
START_WAIT_SECONDS: Final[float] = 10.0
# How long after its definition was written a task may still be "not yet run"; the queued grace.
UNRUN_GRACE_SECONDS: Final[float] = 300.0
STOP_WAIT_SECONDS: Final[float] = 10.0
# How long a release waits for the process or task of a job whose record already says it ended: the
# record turns final a moment before the interpreter has exited (11-18 win2-box: a job that ended
# "done" was still running when its release looked, and the release said False).
RELEASE_WAIT_SECONDS: Final[float] = 3.0
POLL_SECONDS: Final[float] = 0.5
# Service identities: SYSTEM, LOCAL SERVICE, NETWORK SERVICE and every `NT SERVICE\<name>`.
SERVICE_SIDS: Final[tuple[str, ...]] = ("S-1-5-18", "S-1-5-19", "S-1-5-20")
SERVICE_SID_PREFIX: Final[str] = "S-1-5-80-"
# SYSTEM's task names its account by the well-known SID: schtasks cannot map the name it would
# default to ("No mapping between account names and security IDs").
SYSTEM_SID: Final[str] = "S-1-5-18"
# Win32 numbers.
KILL_ON_JOB_CLOSE: Final[int] = 0x2000
EXTENDED_LIMIT_INFORMATION: Final[int] = 9
DETACHED_PROCESS: Final[int] = 0x00000008
CREATE_NEW_PROCESS_GROUP: Final[int] = 0x00000200
CREATE_BREAKAWAY_FROM_JOB: Final[int] = 0x01000000
PROCESS_TERMINATE: Final[int] = 0x0001
PROCESS_QUERY_LIMITED_INFORMATION: Final[int] = 0x1000
SYNCHRONIZE: Final[int] = 0x00100000
STILL_ACTIVE: Final[int] = 259
WAIT_OBJECT_0: Final[int] = 0
ERROR_INVALID_PARAMETER: Final[int] = 87

SYSTEM32: Final[PureWindowsPath] = (
    PureWindowsPath(os.environ.get("SYSTEMROOT", r"C:\Windows")) / "System32"
)
SCHTASKS: Final[str] = str(SYSTEM32 / "schtasks.exe")
WHOAMI: Final[str] = str(SYSTEM32 / "whoami.exe")
POWERSHELL: Final[str] = str(SYSTEM32 / "WindowsPowerShell" / "v1.0" / "powershell.exe")

# No `UserId` and no `LogonType`: the task belongs to the account that registers it, and Task
# Scheduler stores a service identity's task with its service logon (no password, no elevation).
TASK_XML: Final[str] = """<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Principals>
    <Principal id="Author">
{account}      <RunLevel>LeastPrivilege</RunLevel>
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
      <Arguments>{arguments}</Arguments>
      <WorkingDirectory>{home}</WorkingDirectory>
    </Exec>
  </Actions>
</Task>
"""

# A task runs with its account's profile as its home, and the node's service keeps the job store
# under the node home (`ragon web --node-home`): the task's interpreter takes the caller's home
# before anything reads it, and runs `ragon-admin admin-exec --job <id>` as its own process, so
# `/End` stops the job itself. `-X utf8` and `PYTHONUTF8` stand for the service's `PYTHONUTF8=1`
# (the job and its child interpreters); `-P` keeps the working folder, the node home, off
# `sys.path`, as a console script's launcher does.
TASK_FLAGS: Final[tuple[str, ...]] = ("-X", "utf8", "-P")
TASK_BOOT: Final[str] = (
    "import os, sys; os.environ['HOME'] = os.environ['USERPROFILE'] = sys.argv[1]; "
    "os.environ['PYTHONUTF8'] = '1'; "
    "sys.argv = ['ragon-admin', 'admin-exec', '--job', sys.argv[2]]; "
    "from dreamference.cli import main; main()"
)

# The task's state and last result through the Task Scheduler's COM object (numbers, no WMI);
# a task that is not there says `Absent`, any other failure exits 1 and keeps the job's hold.
TASK_QUERY: Final[str] = (
    "$ErrorActionPreference = 'Stop'; "
    "$s = New-Object -ComObject Schedule.Service; $s.Connect(); "
    "try {{ $t = $s.GetFolder('\\').GetTask('{name}') }} catch {{ "
    "$e = $_.Exception; if ($e.InnerException) {{ $e = $e.InnerException }}; "
    "if ($e.HResult -eq -2147024894) {{ 'Absent'; exit 0 }}; exit 1 }}; "
    "$r = [int64]$t.LastTaskResult; if ($r -lt 0) {{ $r += 4294967296 }}; "
    "'{{0}} {{1}}' -f [int]$t.State, $r"
)


# Each kernel32 function used here, with its result and argument types: a handle is 64 bits.
_HANDLE = wintypes.HANDLE
_BOOL = wintypes.BOOL
_DWORD = wintypes.DWORD
_FILETIME_P = ctypes.POINTER(wintypes.FILETIME)
KERNEL32: Final[dict[str, tuple[Any, tuple[Any, ...]]]] = {
    "CreateJobObjectW": (_HANDLE, (ctypes.c_void_p, wintypes.LPCWSTR)),
    "SetInformationJobObject": (_BOOL, (_HANDLE, ctypes.c_int, ctypes.c_void_p, _DWORD)),
    "AssignProcessToJobObject": (_BOOL, (_HANDLE, _HANDLE)),
    "GetCurrentProcess": (_HANDLE, ()),
    "CloseHandle": (_BOOL, (_HANDLE,)),
    "OpenProcess": (_HANDLE, (_DWORD, _BOOL, _DWORD)),
    "GetProcessTimes": (_BOOL, (_HANDLE, _FILETIME_P, _FILETIME_P, _FILETIME_P, _FILETIME_P)),
    "GetExitCodeProcess": (_BOOL, (_HANDLE, ctypes.POINTER(_DWORD))),
    "TerminateProcess": (_BOOL, (_HANDLE, ctypes.c_uint)),
    "WaitForSingleObject": (_DWORD, (_HANDLE, _DWORD)),
}


class NativeJobUnits:
    """The `systemctl --user` words `AdminJobs` uses, on launchd, Task Scheduler and processes."""

    admin_bin: ClassVar[str] = ""
    # The job process's own Job Object: open for its whole life, closing it ends the tree.
    _job_object: ClassVar[int | None] = None

    @classmethod
    def platform(cls) -> str:
        """Returns: str: `sys.platform` (one place for tests to change)."""
        return sys.platform

    @classmethod
    def needed(cls) -> bool:
        """Returns: bool: True where the job units are not systemd's."""
        return cls.platform() in DEFINITIONS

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
    def kernel32(cls) -> ctypes.CDLL:
        """Returns: kernel32 with the result and argument types of every function used here."""
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)  # type: ignore[attr-defined]
        for name, (result, arguments) in KERNEL32.items():
            function = getattr(kernel, name)
            function.restype = result
            function.argtypes = arguments
        return kernel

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
        if verb != START:
            return cls._ask(verb, job, jobs_dir)
        try:
            # A definition is on disk before the manager hears of its job: another start's sweep
            # must not take it for what an ended job left.
            with FileLock.holding(jobs_dir / START_LOCK):
                cls._sweep(jobs_dir, job)
                return cls._ask(verb, job, jobs_dir)
        except OSError as error:
            return cls._answer(1, error=f"the job did not start: {error}")

    @classmethod
    def release(cls, job: str, jobs_dir: Path, wait: float | None = None) -> bool:
        """Removes an ended job's service or task, before its folder (and definition) goes.

        Args:
            job: The job's id.
            jobs_dir: The job store.
            wait: Seconds to wait for a job that still runs to end (None: RELEASE_WAIT_SECONDS;
                a caller that does not know the job ended passes 0).

        Returns:
            bool: True when nothing of the job is left with the manager: its folder may go.
        """
        if not cls.needed():
            return True
        present = [jobs_dir / job / name for name in DEFINITIONS[cls.platform()]]
        if not any(path.exists() for path in present):
            # The definition is written before the manager hears of the job: it never had one.
            return True
        if not cls._wait(
            lambda: cls._ask(IS_ACTIVE, job, jobs_dir).stdout in ENDED,
            RELEASE_WAIT_SECONDS if wait is None else wait,
        ):
            return False
        if not cls._reap(job, jobs_dir):
            return False
        for path in present:
            path.unlink(missing_ok=True)
        return True

    @classmethod
    def _sweep(cls, jobs_dir: Path, starting: str) -> None:
        """Removes the services and tasks of jobs that ended: a status read never does."""
        for name in DEFINITIONS[cls.platform()]:
            for path in jobs_dir.glob(f"*/{name}"):
                job = path.parent.name
                if job != starting and job.isalnum():
                    cls.release(job, jobs_dir, wait=0.0)

    @classmethod
    def _windows_process(cls, job: str, jobs_dir: Path) -> bool:
        return (jobs_dir / job / PROCESS_FILE).exists()

    @classmethod
    def _ask(cls, verb: str, job: str, jobs_dir: Path) -> subprocess.CompletedProcess:
        if cls.platform() == MACOS:
            return cls._launchd(verb, job, jobs_dir / job / PLIST_FILE)
        if verb == START:
            if cls.service_identity():
                return cls._task(verb, job, jobs_dir / job / TASK_FILE)
            return cls._process(verb, job, jobs_dir / job / PROCESS_FILE)
        if cls._windows_process(job, jobs_dir):
            return cls._process(verb, job, jobs_dir / job / PROCESS_FILE)
        if (jobs_dir / job / TASK_FILE).exists():
            return cls._task(verb, job, jobs_dir / job / TASK_FILE)
        # No definition: the job never reached the manager (it is written first), or was reaped.
        return cls._answer(0) if verb == STOP else cls._answer(3, INACTIVE)

    @classmethod
    def _reap(cls, job: str, jobs_dir: Path) -> bool:
        """Unregisters an ended job's service or task: only here, never on a status read.

        Returns:
            bool: True when the manager holds nothing of the job any more.
        """
        if cls.platform() == MACOS:
            service = f"{cls._launchd_domain()}/{LAUNCHD_PREFIX}{job}"
            if cls.run(["launchctl", "bootout", service]).returncode == 0:
                return True
            return cls.run(["launchctl", "print", service]).returncode == LAUNCHD_ABSENT
        if cls._windows_process(job, jobs_dir):
            # An ended process leaves nothing registered.
            return True
        name = TASK_PREFIX + job
        if cls.run([SCHTASKS, "/Delete", "/TN", name, "/F"]).returncode == 0:
            return True
        return cls._task_read(name) == (TASK_ABSENT, "")

    @classmethod
    def account_sid(cls) -> str:
        """Returns: str: The security id of the account this process runs as (any language)."""
        answered = cls.run([WHOAMI, "/user", "/fo", "csv", "/nh"])
        return answered.stdout.strip().rpartition(",")[2].strip('"')

    @classmethod
    def service_identity(cls) -> bool:
        """Returns: bool: True when this process runs as a Windows service identity."""
        sid = cls.account_sid()
        return sid in SERVICE_SIDS or sid.startswith(SERVICE_SID_PREFIX)

    @staticmethod
    def _kill_on_close() -> ctypes.Structure:
        """Returns: JOBOBJECT_EXTENDED_LIMIT_INFORMATION that ends the job's processes with it."""

        class Basic(ctypes.Structure):
            _fields_ = (
                ("PerProcessUserTimeLimit", ctypes.c_int64),
                ("PerJobUserTimeLimit", ctypes.c_int64),
                ("LimitFlags", wintypes.DWORD),
                ("MinimumWorkingSetSize", ctypes.c_size_t),
                ("MaximumWorkingSetSize", ctypes.c_size_t),
                ("ActiveProcessLimit", wintypes.DWORD),
                ("Affinity", ctypes.c_size_t),
                ("PriorityClass", wintypes.DWORD),
                ("SchedulingClass", wintypes.DWORD),
            )

        class Counters(ctypes.Structure):
            _fields_ = tuple((f"c{n}", ctypes.c_uint64) for n in range(6))

        class Extended(ctypes.Structure):
            _fields_ = (
                ("Basic", Basic),
                ("Io", Counters),
                ("ProcessMemoryLimit", ctypes.c_size_t),
                ("JobMemoryLimit", ctypes.c_size_t),
                ("PeakProcessMemoryUsed", ctypes.c_size_t),
                ("PeakJobMemoryUsed", ctypes.c_size_t),
            )

        info = Extended()
        info.Basic.LimitFlags = KILL_ON_JOB_CLOSE
        return info

    @classmethod
    def contain_children(cls) -> bool:
        """Puts this job process in a Windows Job Object that kills its tree when it ends.

        Returns:
            bool: True when it is contained (always False off Windows). A failure runs the job
            uncontained rather than not at all: the stop still ends the job's own process.
        """
        if cls.platform() != WINDOWS or cls._job_object is not None:
            return cls._job_object is not None
        try:
            kernel = cls.kernel32()
            handle = kernel.CreateJobObjectW(None, None)
            if not handle:
                return False
            info = cls._kill_on_close()
            if kernel.SetInformationJobObject(
                handle, EXTENDED_LIMIT_INFORMATION, ctypes.byref(info), ctypes.sizeof(info)
            ) and kernel.AssignProcessToJobObject(handle, kernel.GetCurrentProcess()):
                # The handle stays open for the life of the process; its end closes it.
                cls._job_object = handle
                return True
            kernel.CloseHandle(handle)
        except (OSError, AttributeError, ctypes.ArgumentError):
            pass
        return False

    @classmethod
    def limit_run_time(cls) -> None:
        """Ends this job process after the run time limit, where the manager has none.

        launchd then ends the rest of the job's process group and reports the job failed; on
        Windows the job's Job Object ends its children (a task has its own limit as well).
        """
        if cls.platform() not in DEFINITIONS:
            return
        timer = threading.Timer(RUNTIME_MAX_SECONDS, os._exit, (1,))
        timer.daemon = True
        timer.start()

    @staticmethod
    def _answer(code: int, output: str = "", error: str = "") -> subprocess.CompletedProcess:
        return subprocess.CompletedProcess([], code, output, error)

    # -- launchd -----------------------------------------------------------------------------

    @classmethod
    def _launchd_domain(cls) -> str:
        """The launchd domain a non-root caller may bootstrap an agent into.

        macOS refuses `bootstrap user/<uid>` to a non-root caller (rc 5 on macOS 12 to 27), but
        accepts `gui/<uid>` from any session of that user, SSH included, while the user is logged
        in at the console. Without a login there is no gui domain: `user/<uid>` is the fallback
        (it works for root, and its failure is then reported as the job's own).
        """
        uid = os.getuid()
        if cls.run(["launchctl", "print", f"gui/{uid}"]).returncode == 0:
            return f"gui/{uid}"
        return f"user/{uid}"

    @classmethod
    def _launchd_define(
        cls, label: str, job: str, definition: Path
    ) -> subprocess.CompletedProcess | None:
        """Writes the job's plist; returns an answer only when it could not."""
        try:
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
        except OSError as error:
            return cls._answer(1, error=f"the job's definition was not written: {error}")
        return None

    @classmethod
    def _launchd(cls, verb: str, job: str, definition: Path) -> subprocess.CompletedProcess:
        domain = cls._launchd_domain()
        label = LAUNCHD_PREFIX + job
        service = f"{domain}/{label}"
        if verb == START:
            failed = cls._launchd_define(label, job, definition)
            return failed or cls.run(["launchctl", "bootstrap", domain, str(definition)])
        if verb == STOP:
            return cls.run(["launchctl", "bootout", service])
        printed = cls.run(["launchctl", "print", service])
        if printed.returncode == LAUNCHD_ABSENT:
            return cls._answer(3, INACTIVE)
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
            return cls._answer(0, ACTIVE)
        # An ended service stays loaded until a start's sweep or the prune reaps it.
        return cls._answer(3, INACTIVE if ended == CLEAN_EXIT else FAILED)

    # -- Task Scheduler (the node's service identity) ----------------------------------------

    @classmethod
    def _task(cls, verb: str, job: str, definition: Path) -> subprocess.CompletedProcess:
        name = TASK_PREFIX + job
        if verb == START:
            return cls._task_start(name, job, definition)
        if verb == STOP:
            ended = cls.run([SCHTASKS, "/End", "/TN", name])
            # End is asynchronous: the stop answers once the job's process is gone.
            if cls._wait(lambda: cls._task_read(name)[0] in TASK_SETTLED, STOP_WAIT_SECONDS):
                return cls._answer(0)
            return cls._answer(1, error=ended.stderr or "the job's task is still running")
        state, result = cls._task_read(name)
        answer = cls._task_answer(state, result)
        if (state, result) == (TASK_READY, TASK_NOT_YET_RUN) and cls._left_unrun(definition):
            # Its caller died between /Create and /Run: nothing will start it, so it is over.
            answer = FAILED
        if answer:
            return cls._answer(0 if answer == ACTIVE else 3, answer)
        return cls._answer(1, error="the job's task cannot be read")

    @staticmethod
    def _left_unrun(definition: Path) -> bool:
        """Returns: bool: True when the task was defined longer ago than the grace."""
        try:
            return time.time() - definition.stat().st_mtime >= UNRUN_GRACE_SECONDS
        except OSError:
            return False

    @classmethod
    def _task_start(cls, name: str, job: str, definition: Path) -> subprocess.CompletedProcess:
        try:
            definition.write_text(cls.task_definition(job, cls.account_sid()), encoding="utf-16")
        except OSError as error:
            return cls._answer(1, error=f"the job's definition was not written: {error}")
        made = cls.run([SCHTASKS, "/Create", "/TN", name, "/XML", str(definition), "/F"])
        if made.returncode != 0:
            return made
        started = cls.run([SCHTASKS, "/Run", "/TN", name])
        if started.returncode == 0 and cls._task_began(name):
            return started
        # A Ready task that never ran would be reported active for ever.
        cls.run([SCHTASKS, "/Delete", "/TN", name, "/F"])
        return cls._answer(1, error=started.stderr or "the job's task did not start")

    @staticmethod
    def task_definition(job: str, sid: str = "") -> str:
        """Writes a job's task.

        Args:
            job: The job's id.
            sid: The registering account's security id; SYSTEM's is named in the task.

        Returns:
            str: The task's XML: this interpreter runs the job with this process's home.
        """
        home = str(Path.home())
        arguments = subprocess.list2cmdline([*TASK_FLAGS, "-c", TASK_BOOT, home, job])
        account = f"      <UserId>{SYSTEM_SID}</UserId>\n" if sid == SYSTEM_SID else ""
        return TASK_XML.format(
            account=account,
            seconds=RUNTIME_MAX_SECONDS,
            command=escape(sys.executable),
            arguments=escape(arguments),
            home=escape(home),
        )

    @classmethod
    def _task_began(cls, name: str) -> bool:
        """Returns: bool: True once the task left "not yet run" (or cannot be read: keep it)."""
        return cls._wait(
            lambda: cls._task_read(name) != (TASK_READY, TASK_NOT_YET_RUN), START_WAIT_SECONDS
        )

    @staticmethod
    def _wait(done: Callable[[], bool], seconds: float) -> bool:
        deadline = time.monotonic() + seconds
        while not done():
            if time.monotonic() >= deadline:
                return False
            time.sleep(POLL_SECONDS)
        return True

    @classmethod
    def _task_read(cls, name: str) -> tuple[str, str]:
        """Reads a task's state and last result.

        Returns:
            Tuple[str, str]: Both as numbers; (`Absent`, "") when there is no such task, and
            (`unknown`, "") when it cannot be read, which is never an ended state.
        """
        asked = cls.run(
            [POWERSHELL, "-NoProfile", "-NonInteractive", "-Command", TASK_QUERY.format(name=name)]
        )
        state, _, result = asked.stdout.strip().partition(" ")
        if asked.returncode != 0 or not state:
            return ("unknown", "")
        if state == TASK_ABSENT:
            return (TASK_ABSENT, "")
        return (state, result) if state.isdigit() and result.isdigit() else ("unknown", "")

    @staticmethod
    def _task_answer(state: str, result: str) -> str:
        """Returns: str: `is-active`'s word for a task's state and last result ("" unknown)."""
        if state == TASK_ABSENT:
            return INACTIVE
        if state in TASK_LIVE or (
            state == TASK_READY and result in (TASK_NOT_YET_RUN, TASK_IS_RUNNING)
        ):
            return ACTIVE
        if state == TASK_READY:
            return INACTIVE if result in (CLEAN_EXIT, TASK_STOPPED) else FAILED
        return FAILED if state == TASK_DISABLED else ""

    # -- a detached process (an account reached over SSH) ------------------------------------

    @classmethod
    def spawn(cls, command: Sequence[str]) -> tuple[int, int]:
        """Starts the job's process outside the caller's Job Object (the SSH session's).

        Returns:
            Tuple[int, int]: Its process id and creation time, which together name it.

        Raises:
            OSError: When it cannot start, or the caller's Job Object keeps its children.
        """
        home = Path.home()
        child = subprocess.Popen(
            list(command),
            cwd=home if home.is_dir() else None,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            close_fds=True,
            creationflags=DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB,
        )
        # Popen keeps its handle open, so the id still names this process when it already ended.
        created = cls.process_created(child.pid)
        if created is None:
            raise OSError(f"cannot read the job process {child.pid}")
        return child.pid, created

    @staticmethod
    def last_error() -> int:
        """Returns: int: The Win32 error of the last kernel32 call made here."""
        return int(ctypes.get_last_error())  # type: ignore[attr-defined,unused-ignore]

    @classmethod
    def _open(
        cls, kernel: ctypes.CDLL, pid: int, created: int, access: int
    ) -> tuple[int | None, bool]:
        """Opens the process `pid` that started at `created`.

        Returns:
            Tuple: (its handle, False); (None, True) when it is gone (no such id, or another
            process has the id now); (None, False) when that cannot be told.
        """
        handle = kernel.OpenProcess(access | PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        if not handle:
            return None, cls.last_error() == ERROR_INVALID_PARAMETER
        started = cls._created(kernel, handle)
        if started == created:
            return handle, False
        kernel.CloseHandle(handle)
        return None, started is not None

    @staticmethod
    def _created(kernel: ctypes.CDLL, handle: int) -> int | None:
        times = [wintypes.FILETIME() for _ in range(4)]
        if not kernel.GetProcessTimes(handle, *(ctypes.byref(item) for item in times)):
            return None
        return (times[0].dwHighDateTime << 32) | times[0].dwLowDateTime

    @classmethod
    def process_created(cls, pid: int) -> int | None:
        """Returns: Optional[int]: The creation time of process `pid`, or None."""
        kernel = cls.kernel32()
        handle = kernel.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        if not handle:
            return None
        try:
            return cls._created(kernel, handle)
        finally:
            kernel.CloseHandle(handle)

    @classmethod
    def process_running(cls, pid: int, created: int) -> bool | None:
        """Returns: Optional[bool]: True while the process runs, False once gone, None unknown."""
        kernel = cls.kernel32()
        handle, gone = cls._open(kernel, pid, created, 0)
        if handle is None:
            return False if gone else None
        try:
            code = wintypes.DWORD()
            if not kernel.GetExitCodeProcess(handle, ctypes.byref(code)):
                return None
            return code.value == STILL_ACTIVE
        finally:
            kernel.CloseHandle(handle)

    @classmethod
    def process_stop(cls, pid: int, created: int, seconds: float) -> bool:
        """Ends the process (its Job Object then ends its children) and waits for it.

        Returns:
            bool: True once it is gone, False when it still runs or cannot be ended.
        """
        kernel = cls.kernel32()
        handle, gone = cls._open(kernel, pid, created, PROCESS_TERMINATE | SYNCHRONIZE)
        if handle is None:
            return gone
        try:
            kernel.TerminateProcess(handle, 1)
            return kernel.WaitForSingleObject(handle, int(seconds * 1000)) == WAIT_OBJECT_0
        finally:
            kernel.CloseHandle(handle)

    @classmethod
    def _process(cls, verb: str, job: str, definition: Path) -> subprocess.CompletedProcess:
        if verb == START:
            return cls._process_start(job, definition)
        known = cls._process_known(definition)
        if known is None:
            # Never started: nothing to stop, nothing running.
            return cls._answer(0) if verb == STOP else cls._answer(3, INACTIVE)
        if not known:
            return cls._answer(1, error="the job's process cannot be read")
        if verb == STOP:
            if cls.process_stop(*known, STOP_WAIT_SECONDS):
                return cls._answer(0)
            return cls._answer(1, error="the job's process is still running")
        return cls._process_answer(cls.process_running(*known))

    @classmethod
    def _process_start(cls, job: str, definition: Path) -> subprocess.CompletedProcess:
        try:
            # Windows' `ragon-admin.exe` is a console-script shim whose child Python holds the Job
            # Object: terminating the shim leaves the job and its children running.
            pid, created = cls.spawn(
                [sys.executable, *TASK_FLAGS, "-c", TASK_BOOT, str(Path.home()), job]
            )
        except OSError as error:
            return cls._answer(1, error=f"the job's process did not start: {error}")
        # Whole or absent: a partial definition would read as a process nothing can ever rule out.
        unfinished = definition.with_name(f".{definition.name}.{os.getpid()}.tmp")
        try:
            with unfinished.open("w", encoding="utf-8") as handle:
                handle.write(json.dumps({"pid": pid, "created": created}))
                handle.flush()
                os.fsync(handle.fileno())
            unfinished.replace(definition)
        except OSError as error:
            with contextlib.suppress(OSError):
                unfinished.unlink()
            # Without its definition nothing could ever stop or find the process: end it now.
            cls.process_stop(pid, created, STOP_WAIT_SECONDS)
            return cls._answer(1, error=f"the job's process was not recorded: {error}")
        return cls._answer(0)

    @classmethod
    def _process_answer(cls, running: bool | None) -> subprocess.CompletedProcess:
        if running is None:
            return cls._answer(1, error="the job's process cannot be read")
        # Its exit code is gone with it: a record still open at this point means the job died
        # before it finished, so a queued one is stale at once instead of after the grace.
        return cls._answer(0, ACTIVE) if running else cls._answer(3, FAILED)

    @staticmethod
    def _process_known(definition: Path) -> tuple[int, int] | tuple[()] | None:
        """Returns: (pid, creation time); None when there is no definition; () when unreadable."""
        try:
            known = json.loads(definition.read_text(encoding="utf-8"))
            return int(known["pid"]), int(known["created"])
        except FileNotFoundError:
            return None
        except (OSError, ValueError, KeyError, TypeError):
            return ()
