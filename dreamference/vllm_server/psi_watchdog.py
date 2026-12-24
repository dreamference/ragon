"""Memory Pressure Watchdog for Dreamference.

Watches the kernel's PSI memory-stall accounting during a model load and kills the container
before the host becomes unusable.

This exists because the failure it guards against does not announce itself. On unified memory the
weights vLLM pins are unreclaimable and are not charged to any process the kernel's OOM killer
would choose, so an overcommitted load does not end in a kill — the kernel grinds in reclaim and
the machine stops responding. Six such freezes produced NVRM NV_ERR_NO_MEMORY and
page-cache flushing in the journal, and not one oom-kill line.

systemd-oomd and earlyoom cover the same ground, but only when the host is configured for it:
oomd acts on cgroups explicitly opted in via ManagedOOMMemoryPressure, and the Docker scope sits
in system.slice, which is not opted in by default; earlyoom will not act until free *swap* is also
low, which driver-pinned pages can never make happen. This watchdog needs no root, no cgroup
configuration and no daemon — it reads /proc/pressure/memory and SIGKILLs the container's cgroup.

Three things are load-bearing about the timing, the first two learned from the 14:11 reset:

  * It has to act inside ~20 seconds. That freeze went from the first stalled frame to the power
    button in 20 s, and the previous thresholds (avg10 >= 60% held for 15 s) could not fire in
    under ~25 s, because avg10 is itself a 10-second decaying average and needs ~10 s just to
    climb. The fast rule now holds for 5 s, putting a trip at ~15 s from onset.
  * The kill path cannot allocate, fork, or exec. `docker kill` means exec'ing a ~50 MB Go binary
    and a round trip through dockerd — precisely the work that does not get scheduled during a
    reclaim livelock. The container's cgroup is resolved ahead of time, while the machine is still
    healthy, so that tripping is a read of one small file and a loop of kill(2).
  * The order is fixed: sampler, kill, reports, outcome. The sampler thread starts first. File,
    journal and inbox get a thread each, in that order, woken when the kill is out or its last
    command hangs. While a kill action or a child process is pending, the sampler only kills, waits
    and reaps; without any thread it also writes the file. Once every child is gone it sends the
    rest: the inbox, then the journal, which may block for good.

    Report threads | Recorded beside a hanging command | Follows it     | Lost if the guard is stopped
                   |                                   |                | first or the inbox hangs
    three          | file, journal, inbox              | -              | -
    two            | file, journal                     | inbox          | inbox
    one            | file                              | inbox, journal | inbox, journal
    none           | file, once the command has started| inbox, journal | inbox, journal

    A destination that fails or never answers loses its own line in every row. Without any thread, a
    disk that does not answer also holds the sampler: no report, and no deadline for the command.
"""

import contextlib
import os
import pathlib
import signal
import socket
import subprocess
import sys
import threading
import time
from collections.abc import Callable
from queue import Empty, SimpleQueue
from shutil import which
from typing import Final

PSI_MEMORY_PATH: Final[str] = "/proc/pressure/memory"
# Percentage of wall time during which *every* runnable task was stalled on memory. The `full`
# line is the right signal here: `some` runs high during any large sequential read and would fire
# on healthy loads, whereas sustained `full` means nothing on the machine is making progress.
# 60% matches systemd-oomd's own DefaultMemoryPressureLimit.
PSI_FULL_LIMIT_PCT: Final[float] = 60.0
# How long that has to hold before acting. Deliberately short: avg10 is already a 10-second
# average, so this is a second filter against transient spikes, not the primary one, and every
# second spent here is a second of an unusable desktop.
PSI_TRIP_DURATION_S: Final[float] = 5.0
# A second rule on the 60-second average, which trips on sight. This is not redundant with the
# rule above — it catches the shape that one cannot see. Pressure that oscillates either side of
# 60% resets the fast rule's clock on every dip and can grind indefinitely without ever tripping
# it, while avg60 climbs straight through. A minute in which a quarter of all wall time had every
# task blocked on memory is already a machine nobody can type on.
PSI_SUSTAINED_AVG60_PCT: Final[float] = 25.0
PSI_SAMPLE_INTERVAL_S: Final[float] = 1.0

# Where the container's cgroup shows up, in the order worth trying. The first is cgroup v2 under
# Docker's default systemd driver, the second cgroup v2 under the cgroupfs driver, the third v1.
CGROUP_PROCS_CANDIDATES: Final[tuple[str, ...]] = (
    "/sys/fs/cgroup/system.slice/docker-{id}.scope/cgroup.procs",
    "/sys/fs/cgroup/docker/{id}/cgroup.procs",
    "/sys/fs/cgroup/memory/docker/{id}/cgroup.procs",
)

TRIP_REASON_SPIKE: Final[str] = "avg10"
TRIP_REASON_SUSTAINED: Final[str] = "avg60"

# Docker's control socket, used as a kill path when signalling the container's PIDs directly is not
# permitted — which is the normal case, because `ragon-admin` runs as an ordinary user and the container's
# processes run as root. Talking to the socket costs a connect and one small write; it does not fork
# or exec, which is what rules out the `docker` CLI on a stalling host.
DEFAULT_DOCKER_SOCKET: Final[str] = "/var/run/docker.sock"
HTTP_STATUS_SPLITS: Final[int] = 2
HTTP_STATUS_PARTS: Final[int] = 2
HTTP_OK_MIN: Final[int] = 200
HTTP_OK_END: Final[int] = 300
# The limit for one whole request (connect, send and reply together). It is all that can stand
# between a trip and the `docker kill` fallback when dockerd does not answer.
DOCKER_REQUEST_LIMIT_S: Final[float] = 5.0
DOCKER_CLI_LIMIT_S: Final[float] = 30.0
DOCKER_INSPECT_TIMEOUT_S: Final[float] = 10.0
DOCKER_KILL_ACTION: Final[str] = "kill?signal=SIGKILL"
DOCKER_NOT_RUNNING: Final[str] = "false"
# How long the reports wait for the `docker kill` fallback to end before they go out without its
# result, and how long the watchdog then waits for all of them together.
REPORT_HOLD_S: Final[float] = 5.0
REPORT_WAIT_S: Final[float] = 5.0
INBOX_TIMEOUT_S: Final[float] = 4.0
JOURNAL_REPORT: Final[str] = "journal"  # The one report with a second line, the outcome.
FILE_REPORT: Final[str] = "file"  # The first to get a thread; the lasting record.
# How long stop() lets a trip in progress get its last kill action and its reports out. With the two
# samples it waits first that is 14.5 s: 5 s for a socket request without an answer, up to 5 s for a
# `docker kill` that ends within REPORT_HOLD_S, 4 s for an inbox command that hangs when the sampler
# sends the reports itself, and 0.5 s to write. The limits around it are in psi_guard_unit.
STOP_WAIT_S: Final[float] = 12.5
# How often the foreground guard looks whether its sampler still runs. If it does not, the process
# exits with EXIT_SAMPLER_LOST and the unit starts a new one after its RestartSec of 30 s.
SAMPLER_CHECK_S: Final[float] = 1.0
EXIT_SAMPLER_LOST: Final[int] = 3

# How many times to try turning the container name into a cgroup path before settling for the
# `docker kill` fallback. Resolution costs a fork, and the loop runs for the life of the server —
# retrying forever means forking once a second for hours against a container whose cgroup is never
# going to appear (it exited, or the layout is one this module does not know). A container that
# has not produced a cgroup within this many healthy samples is not about to.
MAX_CGROUP_RESOLVE_ATTEMPTS: Final[int] = 30


def _full_line_averages(line: str) -> tuple[float, float] | None:
    """Returns (avg10, avg60) from a PSI `full` line; None for any other line or one missing either average."""
    if not line.startswith("full"):
        return None
    avg10: float | None = None
    avg60: float | None = None
    for field in line.split():
        if field.startswith("avg10="):
            avg10 = float(field.split("=", 1)[1])
        elif field.startswith("avg60="):
            avg60 = float(field.split("=", 1)[1])
    if avg10 is not None and avg60 is not None:
        return avg10, avg60
    return None


def read_memory_pressure_full() -> tuple[float, float] | None:
    """Reads the `full` line from the kernel's memory pressure accounting.

    Returns:
        Optional[Tuple[float, float]]: (avg10, avg60) — the percentages of the last 10 and 60
        seconds during which all tasks were stalled on memory — or None if PSI is unavailable
        (kernel built without CONFIG_PSI).
    """
    with contextlib.suppress(OSError, ValueError), pathlib.Path(PSI_MEMORY_PATH).open() as f:
        for line in f:
            averages = _full_line_averages(line)
            if averages is not None:
                return averages
    return None


class MemoryPressureWatchdog:
    """Kills a container when sustained memory stalls indicate the host is about to lock up.

    Runs as a daemon thread so it cannot keep the process alive, and stops on its own once the
    load it was guarding finishes.

    Attributes:
        container_name (str): Docker container to kill when a threshold is breached.
        limit_pct (float): `full avg10` percentage that counts as dangerous.
        trip_duration_s (float): How long limit_pct must hold continuously before killing.
        sustained_pct (float): `full avg60` percentage that trips on sight.
        sample_interval_s (float): Delay between samples.
        tripped (bool): True if the watchdog fired.
        stop_requested (bool): Set by a signal handler, which may take no lock; the sampler reads it
            before each sample and before a kill. stop() still has to follow.
    """

    def __init__(
        self,
        container_name: str,
        limit_pct: float = PSI_FULL_LIMIT_PCT,
        trip_duration_s: float = PSI_TRIP_DURATION_S,
        sustained_pct: float = PSI_SUSTAINED_AVG60_PCT,
        sample_interval_s: float = PSI_SAMPLE_INTERVAL_S,
        on_trip: Callable[[str, float, float], None] | None = None,
    ):
        """Set up the watchdog.

        Args:
            container_name (str): Docker container to kill when a threshold is breached.
            limit_pct (float): `full avg10` percentage that counts as dangerous.
            trip_duration_s (float): How long limit_pct must hold continuously before killing.
            sustained_pct (float): `full avg60` percentage that trips on sight.
            sample_interval_s (float): Delay between samples.
            on_trip (Optional[Callable[[str, float, float], None]]): Called with (reason, pressure,
                seconds held) after the watchdog successfully kills the container, on the
                thread that wrote the journal's trip line. `reason` is one of TRIP_REASON_SPIKE or
                TRIP_REASON_SUSTAINED.
        """
        self.container_name = container_name
        self.limit_pct = limit_pct
        self.trip_duration_s = trip_duration_s
        self.sustained_pct = sustained_pct
        self.sample_interval_s = sample_interval_s
        self.tripped = False
        self.killed = False
        self._on_trip = on_trip
        # (reason, pressure, seconds held); None until the watchdog fires.
        self._trip_reading: tuple[str, float, float] | None = None
        # The reports nobody has taken on yet; whoever pops one sends it, so each goes out once.
        # In the order they get a thread, so the file is without one only if there is none at all.
        self._unclaimed: dict[str, Callable[[str], None]] = {
            FILE_REPORT: self._report_to_file,
            JOURNAL_REPORT: self._report_to_journal,
            "inbox": self._report_to_inbox,
        }
        self._unsent = set(self._unclaimed)
        # Only the sampler thread touches this, so no report is ever given two threads.
        # Every name is there from the start, so that noting a thread needs no memory.
        self._report_threads: dict[str, threading.Thread | None] = dict.fromkeys(self._unclaimed)
        # Set once the kill is out, or just before its last and slowest path. On that path the
        # reports then hold back for REPORT_HOLD_S, or until _hold_over.
        self._reports_due = threading.Event()
        self._hold_over = threading.Event()
        # Set once the result of the kill is known and no child is left. The outcome waits for it,
        # and so does what the sampler sends beyond the file.
        self._kill_over = threading.Event()
        # Set once every trip line is out, or the watchdog has stopped waiting for them.
        self._settled = threading.Event()
        self._stop = threading.Event()
        self.stop_requested = False
        self._thread: threading.Thread | None = None
        # Resolved lazily while the host is healthy, so that tripping never has to fork.
        self._cgroup_procs: str | None = None
        self._resolve_attempts = 0
        # The container's full ID, kept from the same `docker inspect` that finds the cgroup. The
        # socket kill path addresses the container by ID, and resolving it at trip time would mean
        # the fork this class exists to avoid.
        self._container_id: str | None = None
        # Whether this process may actually signal the container's processes. Probed while healthy
        # rather than assumed: reading cgroup.procs needs no privilege, but signalling the root-owned
        # processes it lists does, so "I can see the PIDs" and "I can kill them" are different
        # questions and the code used to conflate them.
        self._direct_kill_ok: bool | None = None

    def start(self) -> bool:
        """Starts watching, unless the kernel does not expose PSI.

        The sampler is the guard, and the reports are optional: it alone hands out their threads,
        so if it cannot start, the error is the caller's and no report thread is left waiting.
        After a stop or a failed start the object is used up: another start() watches nothing.

        Returns:
            bool: False if PSI is unavailable, otherwise True: the watchdog is running, or a stop
            came first and there is nothing left to watch.
        """
        if read_memory_pressure_full() is None:
            return False
        if self._stopping():
            return True
        self._thread = threading.Thread(target=self._run, name="psi-watchdog", daemon=True)
        try:
            self._thread.start()
        except BaseException:
            # Memory can also run out after the thread began. One that has yet to reach its first
            # sample finds this and ends; stop() waits for one that is further.
            self.stop_requested = True
            if not self._thread.is_alive():
                self._thread = None  # Nothing for stop() to wait for.
            raise
        return True

    def _stopping(self) -> bool:
        """True once a stop was asked for, by a signal handler or by stop()."""
        return self.stop_requested or self._stop.is_set()

    def sampler_lost(self) -> bool:
        """True if the sampler has ended by itself: no trip, no stop, and nobody watches any more."""
        ended = self._thread is not None and not self._thread.is_alive()
        return ended and not self.tripped and not self._stopping()

    def stop(self) -> None:
        """Stops watching. Safe to call whether or not the watchdog was started or has fired.

        A trip in progress first gets its last kill action and its reports out, for at most
        STOP_WAIT_S: the caller may be a process about to exit, and the threads end with it.
        """
        self._stop.set()
        if self._thread is None:
            return
        self._thread.join(timeout=self.sample_interval_s * 2)
        if self.tripped and self._thread.is_alive():
            self._settled.wait(STOP_WAIT_S)

    def _run(self) -> None:
        """Samples pressure until told to stop, killing the container if either rule fires.

        Everything in the loop is wrapped, because an exception here does not merely lose one
        reading — it ends the thread, and the guard is then silently absent for the rest of the load.
        A watchdog that has stopped watching is worse than one that never started. Losing a sample to
        a transient error costs one second. Should the thread end all the same, main() notices.

        The report threads are handed out before the first sample, which may already trip.
        """
        breach_started_at: float | None = None
        handed_out = False

        while not self.tripped:
            try:
                if self._stopping():
                    break
                if not handed_out:
                    handed_out = True
                    self._start_reports()
                breach_started_at = self._sample(breach_started_at)
                if not self.tripped:
                    self._stop.wait(self.sample_interval_s)
            except Exception:  # noqa: BLE001 - any error must not end the watchdog thread; see the docstring
                breach_started_at = None
                if not self.tripped:
                    time.sleep(self.sample_interval_s)  # Unlike the wait above it needs no memory.
        self._reports_due.set()  # Without a trip there is nothing to report, and the threads end.

    def _sample(self, breach_started_at: float | None) -> float | None:
        """Takes one pressure reading and acts on it.

        Args:
            breach_started_at (Optional[float]): monotonic time the current run of over-limit
                avg10 samples began, or None if the last sample was below the limit.

        Returns:
            Optional[float]: The breach start to carry into the next sample.
        """
        reading = read_memory_pressure_full()
        if reading is None:
            return None

        avg10, avg60 = reading

        # The sustained rule first: if it is already true, no amount of waiting on the spike
        # rule's clock is going to produce a better answer.
        if avg60 >= self.sustained_pct:
            self._trip(TRIP_REASON_SUSTAINED, avg60, 60.0)
            return None

        if avg10 >= self.limit_pct:
            now = time.monotonic()
            if breach_started_at is None:
                return now
            if now - breach_started_at >= self.trip_duration_s:
                self._trip(TRIP_REASON_SPIKE, avg10, now - breach_started_at)
            return breach_started_at

        # Below the limit: the clock resets. The fast rule is for sustained stalls, not for the
        # spikes a large sequential read produces on its way through, and the avg60 rule above is
        # what stops a well-timed dip from buying an unhealthy load free time.
        #
        # Also the moment to afford the one fork this class makes: resolving the cgroup while the
        # host is healthy keeps the trip path down to a file read and kill(2).
        self._ensure_cgroup_resolved()
        return None

    def _ensure_cgroup_resolved(self) -> None:
        """Resolves and caches the container's cgroup.procs path, if it has not been already.

        Called only from healthy samples. Resolution needs `docker inspect` to turn the container
        name into an ID, which is exactly the fork-and-exec that must not happen once the host is
        stalling — so it happens now, seconds after launch, and the result is kept. The name is
        asked once: a container that takes it over later is not the one being guarded.
        """
        if self._cgroup_procs is not None or self._resolve_attempts >= MAX_CGROUP_RESOLVE_ATTEMPTS:
            return
        self._resolve_attempts += 1
        if self._container_id is None:
            self._container_id = self._inspect_id()
        if self._container_id is None:
            # Container has not started yet, or is already gone. Try again on the next sample.
            return
        for template in CGROUP_PROCS_CANDIDATES:
            path = template.format(id=self._container_id)
            if pathlib.Path(path).exists():
                self._cgroup_procs = path
                # Read it once so the dentry and inode are warm and the trip-path read cannot
                # itself block on I/O that the stall has made slow.
                self._probe_direct_kill(self._read_cgroup_pids())
                return

    def _inspect_id(self) -> str | None:
        """Asks docker for the full ID of the container that has the name now, or None."""
        try:
            result = subprocess.run(
                ["docker", "inspect", "--format", "{{.Id}}", self.container_name],
                capture_output=True,
                text=True,
                timeout=10,
            )
        except (OSError, subprocess.SubprocessError):
            return None
        return (result.stdout.strip() or None) if result.returncode == 0 else None

    def _target(self) -> str:
        """The container in every call about it: its ID, or its name if no ID was ever resolved."""
        return self._container_id or self.container_name

    def _probe_direct_kill(self, pids: list[int]) -> None:
        """Determines whether this process is allowed to signal the container's processes.

        Signal 0 asks the kernel the permission question without delivering anything, so this is
        free and safe to run against a healthy container. The answer is almost always no: the
        container runs as root and `ragon-admin` does not, so `os.kill` raises EPERM. Knowing that in
        advance is what lets `_kill` choose a path that works instead of discovering the problem
        while the host is stalling — which is what happened before, silently, because EPERM was
        swallowed by the same handler that ignores already-dead PIDs.

        Args:
            pids (List[int]): PIDs currently in the container's cgroup.
        """
        for pid in pids:
            try:
                os.kill(pid, 0)
                self._direct_kill_ok = True
                return
            except PermissionError:
                self._direct_kill_ok = False
                return
            except OSError:
                # Process exited between the read and the probe; try the next one.
                continue

    def _read_cgroup_pids(self) -> list[int]:
        """Reads the PIDs currently in the container's cgroup.

        Returns:
            List[int]: The PIDs, or an empty list if the cgroup is unknown or unreadable.
        """
        if self._cgroup_procs is None:
            return []
        try:
            with pathlib.Path(self._cgroup_procs).open() as f:
                return [int(line) for line in f.read().split() if line.isdigit()]
        except (OSError, ValueError):
            return []

    def _trip(self, reason: str, pressure: float, held_for_s: float) -> None:
        """Kills the container and waits a bounded time for the reports, unless a stop came first.

        `_kill` lets the reports out as soon as its kill is out; here they are due at the latest.
        A stop that arrives while the pressure is read still prevents the kill; one that arrives
        later finds `tripped` set and waits.

        Args:
            reason (str): Which rule fired — TRIP_REASON_SPIKE or TRIP_REASON_SUSTAINED.
            pressure (float): The reading that triggered the kill.
            held_for_s (float): The window that reading covers.
        """
        if self._stopping():
            return
        self._trip_reading = (reason, pressure, held_for_s)
        self.tripped = True
        try:
            self.killed = self._kill()
        finally:
            self._kill_over.set()
            self._release_reports()
            deadline = time.monotonic() + REPORT_WAIT_S
            for thread in self._report_threads.values():
                if thread is not None and thread.is_alive():
                    thread.join(timeout=max(0.0, deadline - time.monotonic()))
            self._settled.set()

    def _start_reports(self) -> None:
        """Starts one waiting thread per report, except for those that have one.

        One each, so that a destination that never answers holds up only itself. They start with
        the watchdog, because a new thread needs memory; one that could not start is tried again
        once the kill is out or its last command runs. Runs on the sampler thread only: with a
        second caller two threads could go to one report and none to the next. Whatever goes wrong
        here, the sampler goes on without the thread. Each is noted before it starts: if memory runs
        out after it began, it still counts as soon as it runs.
        """
        with contextlib.suppress(Exception):
            for name in tuple(self._unclaimed):
                if self._has_thread(name):
                    continue
                thread = threading.Thread(
                    target=self._await_report, args=(name,), name="psi-report", daemon=True
                )
                self._report_threads[name] = thread
                thread.start()

    def _has_thread(self, name: str) -> bool:
        """True while the report's thread runs; one that never started or has died does not count."""
        thread = self._report_threads[name]
        return thread is not None and thread.is_alive()

    def _release_reports(self) -> None:
        """Lets the reports out, and sends those here that have no thread even now.

        Until the kill is over that is at most the file: a wait here holds up a command's deadline.
        An error ends here. During the kill that delays a report at most: `_trip` lets them out again.
        """
        try:
            self._hold_over.set()
            self._reports_due.set()
            self._start_reports()
            for name in (FILE_REPORT, "inbox", JOURNAL_REPORT):
                allowed = name == FILE_REPORT or self._kill_over.is_set()
                if allowed and not self._has_thread(name):
                    self._send(name)
        except Exception:  # noqa: BLE001 - a report may cost neither a kill path nor its result
            return

    def _await_report(self, name: str) -> None:
        """Waits until the kill is out, then sends one report."""
        self._reports_due.wait()
        if self._trip_reading is None:
            return
        self._hold_over.wait(REPORT_HOLD_S)
        self._send(name)

    def _send(self, name: str) -> None:
        """Sends the trip line to one destination, unless another thread has; errors end here.

        Whoever wrote the journal's trip line adds the outcome once the kill is over.
        """
        send = self._unclaimed.pop(name, None)
        if send is None or self._trip_reading is None:
            return
        reason, pressure, held_for_s = self._trip_reading
        with contextlib.suppress(Exception):
            send(
                f"memory stalled {pressure:.0f}% of the last {held_for_s:.0f}s ({reason}); "
                f"kill requested for '{self.container_name}'"
            )
        self._unsent.discard(name)
        if not self._unsent:
            self._settled.set()
        if name == JOURNAL_REPORT:
            self._kill_over.wait()
            with contextlib.suppress(Exception):
                self._report_outcome(*self._trip_reading)

    @staticmethod
    def _report_to_journal(line: str) -> None:
        """Writes the trip to standard output."""
        sys.stdout.write(line + "\n")
        sys.stdout.flush()

    def _report_outcome(self, reason: str, pressure: float, held_for_s: float) -> None:
        """Calls the caller back after a kill, or says on standard output that there was none."""
        if self.killed:
            if self._on_trip is not None:
                self._on_trip(reason, pressure, held_for_s)
            return
        # Never claim a kill that did not happen. The caller's message says the memory has been
        # given back, and acting on that when the container is still running is worse than the
        # silence — it sends the operator looking for a different cause while the host freezes.
        sys.stdout.write(
            f"\n🛑 Memory stalled {pressure:.0f}% of the last {held_for_s:.0f}s ({reason}) "
            f"and every path to kill '{self.container_name}' failed.\n"
            f"   The container is still running and the host is still at risk. Kill it now:\n"
            f"     docker kill {self._target()}\n"
            "\n"
        )
        sys.stdout.flush()

    @staticmethod
    def _report_to_file(line: str) -> None:
        """Appends the trip to the state file, without waiting for a reader.

        `O_NONBLOCK` makes a FIFO that nobody reads or a full one an error at once. It does not
        bound a write to a disk that has stopped answering.
        """
        path = pathlib.Path.home() / ".local/state/ragon/psi-trips.log"
        path.parent.mkdir(parents=True, exist_ok=True)
        flags = os.O_WRONLY | os.O_APPEND | os.O_CREAT | getattr(os, "O_NONBLOCK", 0)
        log = os.open(path, flags, 0o666)
        try:
            os.write(log, f"{line}\n".encode())
        finally:
            os.close(log)

    @classmethod
    def _report_to_inbox(cls, line: str) -> None:
        """Hands the trip to the coordinator's inbox command, where there is one."""
        if executable := which("coord-inbox"):
            inbox = subprocess.Popen(
                [executable, "add", f"psi-watchdog: {line}"],
                stdin=subprocess.DEVNULL,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            cls._reap(inbox, INBOX_TIMEOUT_S)

    @staticmethod
    def _reap(process: subprocess.Popen[bytes], limit_s: float) -> bool:
        """Waits for a child, and ends it after limit_s. True if it succeeded in time."""
        try:
            return process.wait(timeout=limit_s) == 0
        except subprocess.TimeoutExpired:
            with contextlib.suppress(OSError, subprocess.TimeoutExpired):
                process.kill()
                process.wait(timeout=1)
            return False

    def _kill(self) -> bool:
        """Frees the container's memory as fast as the host allows.

        Three paths, in order of how much the host has to be working for them to succeed:

        1. SIGKILL straight to the cgroup's PIDs. No allocation, no fork, no daemon — but only
           available when this process may signal them, which means running as root.
        2. A kill request written to Docker's control socket. One connect and one small write, no
           process creation. This is the path that actually runs in normal use.
        3. The `docker` CLI. Forks and execs a large Go binary and waits on dockerd, which is the
           work least likely to be scheduled during a reclaim livelock — so it is the last resort,
           not the fallback it used to be.

        Each path is tried once, and any error in it means that it did not kill, so that the next has
        its turn: memory that runs out in one is no reason to spare the container. The guards are
        plain `try` statements, because entering one needs no memory.

        Nothing is asked before the last path has run: whether the container stopped after a
        request that got no answer, or that an error cut off, is checked only when the `docker` CLI
        could not kill it either.

        The previous version returned after step 1 whenever the cgroup listed any PIDs, treating a
        successful *read* as a successful *kill*. Since EPERM was caught alongside "process already
        gone", an unprivileged watchdog killed nothing, reported a kill, and left the host to freeze.

        After path 1, dockerd has seen the processes die, not a stop, so `--restart unless-stopped`
        would start the container again and reload the model on the host that just ran out of
        memory, with this watchdog already tripped. The memory is free by then, so turning the
        restart policy off may cost a fork. The reports are let out first: dockerd may never
        answer, and the guard may be stopped meanwhile.

        Returns:
            bool: True if one of the paths reports having killed the container.
        """
        try:
            signalled = bool(self._direct_kill_ok) and self._signal_container()
        except Exception:  # noqa: BLE001 - any error means that this path did not kill
            signalled = False
        if signalled:
            self._release_reports()
            try:
                self._keep_down()
            except Exception:  # noqa: BLE001 - not from its last step, which is thus still to come
                self._keep_down_by_cli()
            return True

        try:
            answer = self._kill_via_docker_socket()
        except Exception:  # noqa: BLE001 - as above; the request may have gone out, so None
            answer = None
        if answer:
            return True

        try:
            killed = self._docker_cli("kill")
        except Exception:  # noqa: BLE001 - as above
            killed = False
        if killed:
            return True
        # Only a question is left, and it may take DOCKER_INSPECT_TIMEOUT_S.
        self._release_reports()
        # `docker kill` also fails on a container that the unanswered request already stopped.
        return answer is None and self._docker_container_stopped()

    def _signal_container(self) -> bool:
        """Sends SIGKILL to every PID in the container's cgroup; True if that killed it."""
        signalled = False
        for pid in self._read_cgroup_pids():
            try:
                os.kill(pid, getattr(signal, "SIGKILL", signal.SIGTERM))
                signalled = True
            except PermissionError:
                # Permission was probed while healthy, so this means it changed underneath us.
                # Stop trusting the fast path and fall through to the socket.
                self._direct_kill_ok = False
                return False
            except OSError:
                continue
        return signalled

    def _keep_down(self) -> None:
        """Turns off the container's restart policy after its processes were killed behind dockerd.

        Over the control socket first, then through the `docker` CLI. A failure is not reported:
        the kill itself already succeeded, and nothing more can be done for the host here.
        """
        if self._docker_api("update", b'{"RestartPolicy": {"Name": "no"}}'):
            return
        self._keep_down_by_cli()

    def _keep_down_by_cli(self) -> None:
        """The last step of `_keep_down`; an error ends here, for the container is dead already."""
        try:
            self._docker_cli("update", "--restart=no")
        except Exception:  # noqa: BLE001 - it may not turn the kill into a failure
            return

    def _docker_cli(self, *command: str) -> bool:
        """Runs one `docker` command about the container, the last one there is, for up to 30 s.

        It may hang with the host, so the reports go out beside it: at once if the kill is already
        out, otherwise REPORT_HOLD_S after it began. Report threads that could not start before are
        tried again only when the command runs, so that they never hold up a kill. An error while the
        reports are let out does not keep the command from running, and one beside the running
        command does not abandon it.

        Returns:
            bool: True if the command succeeded.
        """
        deadline = time.monotonic() + DOCKER_CLI_LIMIT_S
        with contextlib.suppress(Exception):
            self._reports_due.set()
        try:
            process = subprocess.Popen(
                ["docker", *command, self._target()],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
        except (OSError, subprocess.SubprocessError):
            return False
        try:
            self._start_reports()
            return process.wait(timeout=0 if self._hold_over.is_set() else REPORT_HOLD_S) == 0
        except Exception:  # noqa: BLE001 - mostly TimeoutExpired; the child runs on after any error
            self._release_reports()
        return self._reap(process, max(0.0, deadline - time.monotonic()))

    def _kill_via_docker_socket(self) -> bool | None:
        """Asks dockerd to SIGKILL the container over its unix socket, without forking.

        Returns:
            Optional[bool]: True if dockerd acknowledged the kill, None if the request was sent
            and no answer came, False otherwise.
        """
        return self._docker_api(DOCKER_KILL_ACTION)

    @staticmethod
    def _docker_socket_path() -> str | None:
        """Returns the path of dockerd's local socket, or None for a TCP or ssh endpoint."""
        docker_host = os.getenv("DOCKER_HOST", "")
        if docker_host.startswith("unix://"):
            return docker_host[len("unix://") :]
        return None if docker_host else DEFAULT_DOCKER_SOCKET

    def _docker_api(self, action: str, body: bytes = b"") -> bool | None:
        """Sends one POST about the container to dockerd over its unix socket, without forking.

        Addressed by container ID when one was resolved and by name otherwise; the Engine API
        accepts either. Everything here is deliberately hand-rolled rather than routed through an
        HTTP client library, because the point is to make exactly one connect and one write while
        the machine is stalling. Connect, send and reply share DOCKER_REQUEST_LIMIT_S.

        Args:
            action: The path after `/containers/<target>/`, with its query.
            body: A JSON body, or none.

        Returns:
            Optional[bool]: True if dockerd answered 2xx, None if the whole request was sent and
            no answer came in time, False otherwise.
        """
        sock_path = self._docker_socket_path()
        if sock_path is None:
            return False

        headers = f"POST /containers/{self._target()}/{action} HTTP/1.1\r\nHost: docker\r\n"
        if body:
            headers += f"Content-Type: application/json\r\nContent-Length: {len(body)}\r\n"
        request = f"{headers}Connection: close\r\n\r\n".encode() + body

        af_unix = getattr(socket, "AF_UNIX", None)
        if af_unix is None:
            return False

        deadline = time.monotonic() + DOCKER_REQUEST_LIMIT_S

        def _limit(sock: socket.socket) -> None:
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError
            sock.settimeout(left)

        try:
            with socket.socket(af_unix, socket.SOCK_STREAM) as sock:
                _limit(sock)
                sock.connect(sock_path)
                _limit(sock)
                sock.sendall(request)
                try:
                    _limit(sock)
                    status = sock.recv(64)
                except TimeoutError:
                    return None
        except OSError:
            return False

        # b'HTTP/1.1 204 No Content' on a kill; 404 if it already exited, which is not a failure
        # of this watchdog but is not a kill either.
        parts = status.split(b" ", HTTP_STATUS_SPLITS)
        if len(parts) < HTTP_STATUS_PARTS or not parts[1].isdigit():
            return False
        return HTTP_OK_MIN <= int(parts[1]) < HTTP_OK_END

    def _docker_container_stopped(self) -> bool:
        """Checks the same container on the same socket after a kill request got no answer."""
        try:
            result = subprocess.run(
                [
                    "docker",
                    "--host",
                    f"unix://{self._docker_socket_path()}",
                    "inspect",
                    "--format",
                    "{{.State.Running}}",
                    self._target(),
                ],
                capture_output=True,
                text=True,
                timeout=DOCKER_INSPECT_TIMEOUT_S,
            )
        except (OSError, subprocess.SubprocessError):
            return False
        return result.returncode == 0 and result.stdout.strip() == DOCKER_NOT_RUNNING


def main(argv: list[str] | None = None) -> int:
    """Runs the watchdog in the foreground, as the `ragon-psi-guard` user unit does.

    Args:
        argv (Optional[List[str]]): The container name; defaults to `sys.argv[1:]`.

    Returns:
        int: 0 when stopped, 1 when the watchdog fired, 2 on a usage error or without PSI,
        EXIT_SAMPLER_LOST when nobody watches any more, so that the unit starts the guard again.
    """
    args = sys.argv[1:] if argv is None else argv
    if len(args) != 1:
        sys.stdout.write("usage: python -m dreamference.vllm_server.psi_watchdog CONTAINER\n")
        return 2

    def _report(reason: str, pressure: float, window_s: float) -> None:
        sys.stdout.write(
            f"memory stalled {pressure:.0f}% of the last {window_s:.0f}s ({reason}); "
            f"'{args[0]}' was killed\n"
        )
        sys.stdout.flush()

    watchdog = MemoryPressureWatchdog(args[0], on_trip=_report)
    stop_asked: SimpleQueue[None] = SimpleQueue()

    def _on_stop(*_: object) -> None:
        # A handler runs in the main thread, inside whatever that waits for. An Event would wait for
        # its own lock; a plain attribute and a SimpleQueue do not. The attribute comes first: it
        # needs no memory, and from here on no new kill begins. The queue only ends the wait below.
        watchdog.stop_requested = True
        stop_asked.put(None)

    # Before the start, because the first sample may already trip.
    signal.signal(signal.SIGTERM, _on_stop)
    try:
        if not watchdog.start():
            sys.stdout.write("the kernel does not expose /proc/pressure/memory\n")
            return 2
        while not watchdog.stop_requested:
            with contextlib.suppress(Empty):
                stop_asked.get(timeout=SAMPLER_CHECK_S)
            if watchdog.sampler_lost():
                sys.stdout.write("the memory watchdog stopped sampling; it has to start again\n")
                return EXIT_SAMPLER_LOST
    finally:
        watchdog.stop()  # Also after an error: a trip under way gets its kill and its reports out.
    return 1 if watchdog.tripped else 0


if __name__ == "__main__":
    raise SystemExit(main())
