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
configuration and no daemon — it reads /proc/pressure/memory and kills the container's cgroup.

It acts on one container only: the one whose full ID the server start had written down when it made the
container (container_record). That record is read at any reading, so a guard that starts under pressure
can act too. A name is never a target, nor is what Docker says about it: it only gives a line in the
trip file and the journal. Without the record there is no stop and no mark that there was one, but such
a line; the next reading looks again.

Three things are load-bearing about the timing, the first two learned from the 14:11 reset:

  * It has to act inside ~20 seconds. That freeze went from the first stalled frame to the power
    button in 20 s, and the previous thresholds (avg10 >= 60% held for 15 s) could not fire in
    under ~25 s, because avg10 is itself a 10-second decaying average and needs ~10 s just to
    climb. The fast rule now holds for 5 s, putting a trip at ~15 s from onset.
  * The kill path cannot allocate, fork, or exec. `docker kill` means exec'ing a ~50 MB Go binary
    and a round trip through dockerd — precisely the work that does not get scheduled during a
    reclaim livelock. The container's cgroup is resolved ahead of time, while the machine is still
    healthy, so that tripping is one small write to its cgroup.kill. No signal goes to a number from
    a list: between the list and the signal a number can become another process's.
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
import errno
import json
import os
import pathlib
import signal
import socket
import subprocess
import sys
import time
from collections.abc import Callable
from queue import Empty, SimpleQueue
from shutil import which
from typing import Final

from dreamference.config.container_restart import ContainerRestart
from dreamference.vllm_server.container_record import (
    CHECK_CONTAINER_ID,
    FULL_CONTAINER_ID,
    ContainerRecord,
)
from dreamference.vllm_server.open_once_gate import OpenOnceGate
from dreamference.vllm_server.unwaited_thread import UnwaitedThread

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
# Docker's default systemd driver, the second cgroup v2 under the cgroupfs driver, the third v1, which
# has no cgroup.kill, so that Docker has to stop the container there.
CGROUP_CANDIDATES: Final[tuple[str, ...]] = (
    "/sys/fs/cgroup/system.slice/docker-{id}.scope",
    "/sys/fs/cgroup/docker/{id}",
    "/sys/fs/cgroup/memory/docker/{id}",
)
CGROUP_KILL: Final[str] = "cgroup.kill"  # Kills the whole cgroup, new processes included.
CGROUP_EVENTS: Final[str] = "cgroup.events"
CGROUP_IS_EMPTY: Final[str] = "populated 0"
# How long the killed processes may take to be gone, freeing their memory, before Docker is asked too.
CGROUP_EMPTY_LIMIT_S: Final[float] = 5.0
CGROUP_EMPTY_PAUSE_S: Final[float] = 0.05
# How long to see that Docker does not start the container again: it had decided to if it saw the end
# before the restart policy was off. It waits 100 ms after a run of 10 s or more, longer after short ones.
STAYS_DOWN_S: Final[float] = 2.0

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
# The limit for one question over the socket about a container's present name, after the kill.
IDENTITY_LIMIT_S: Final[float] = 2.0
DOCKER_CLI_LIMIT_S: Final[float] = 30.0
DOCKER_INSPECT_TIMEOUT_S: Final[float] = 10.0
# After a direct kill Docker refuses to change the restart policy until it has seen the container
# end (error 500; it took 1 s once): how long to wait before each further try, and how long after the
# first one no further try begins, so that a Docker that does not answer is not asked again.
RESTART_POLICY_PAUSES_S: Final[tuple[float, ...]] = (1.0, 2.0, 4.0)
RESTART_POLICY_LIMIT_S: Final[float] = 10.0
REPLY_CHUNK: Final[int] = 65536
DOCKER_KILL_ACTION: Final[str] = "kill?signal=SIGKILL"
DOCKER_UPDATE_ACTION: Final[str] = "update"
DOCKER_NO_RESTART: Final[bytes] = b'{"RestartPolicy": {"Name": "no"}}'
DOCKER_NOT_RUNNING: Final[str] = "false"
DOCKER_RUNNING: Final[str] = "true"
# How long the reports wait for the `docker kill` fallback to end before they go out without its
# result, and how long the watchdog then waits for all of them together.
REPORT_HOLD_S: Final[float] = 5.0
REPORT_WAIT_S: Final[float] = 5.0
INBOX_TIMEOUT_S: Final[float] = 4.0
CHILD_KILLS: Final[int] = 2  # How often to try to end a child: a try can fail for lack of memory.
JOURNAL_REPORT: Final[str] = "journal"  # The one report with a second line, the outcome.
FILE_REPORT: Final[str] = "file"  # The first to get a thread; the lasting record.
# How long stop() lets a trip in progress get its last kill action and its reports out. With the two
# samples it waits first that is 14.5 s: 5 s for a socket request without an answer, up to 5 s for a
# `docker kill` that ends within REPORT_HOLD_S, 4 s for an inbox command that hangs when the sampler
# sends the reports itself, and 0.5 s to write. The limits around it are in psi_guard_unit. A direct
# kill whose processes stay CGROUP_EMPTY_LIMIT_S takes that from the paths after it, but not the kill:
# it has been sent.
STOP_WAIT_S: Final[float] = 12.5
# How often the foreground guard looks whether its sampler still runs. If it does not, the process
# exits with EXIT_SAMPLER_LOST and the unit starts a new one after its RestartSec of 30 s.
SAMPLER_CHECK_S: Final[float] = 1.0
EXIT_SAMPLER_LOST: Final[int] = 3

# How long a sample waits for the record of the container, which is a small file. One that takes longer
# is read on beside the sampling: its disk may not answer.
RECORD_WAIT_S: Final[float] = 0.2
# How often to ask who has the container's name with every healthy sample, and how long to wait between
# two questions after that. Each costs a fork, and the loop runs for the life of the server. It does not
# give up before Docker has answered: the guard starts before `docker run`.
EAGER_RESOLVE_ATTEMPTS: Final[int] = 30
RESOLVE_PAUSE_S: Final[float] = 10.0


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


def _kernel_lacks_psi() -> bool:
    """True if the kernel has no PSI at all; False also when it only could not be read this time."""
    try:
        with pathlib.Path(PSI_MEMORY_PATH).open() as f:
            f.readline()
    except OSError as error:
        # No file without CONFIG_PSI or with `psi=0`; some kernels refuse to read the one they have.
        return error.errno in (errno.ENOENT, errno.EOPNOTSUPP)
    return False


def read_memory_pressure_full() -> tuple[float, float] | None:
    """Reads the `full` line from the kernel's memory pressure accounting.

    Returns (avg10, avg60), the percentages of the last 10 and 60 seconds during which all tasks were
    stalled on memory, or None if PSI is unavailable (kernel built without CONFIG_PSI).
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
        tripped (bool): True if the watchdog fired.
        stop_requested (bool): Set by a signal handler, which may take no lock; the sampler reads it
            before each sample and before a kill. stop() still has to follow: it settles which of
            the two came first.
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
            container_name (str): Docker container to kill when a threshold is breached. The name
                finds the record of its ID (ContainerRecord); only that ID is acted on.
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
        self._report_threads: dict[str, UnwaitedThread | None] = dict.fromkeys(self._unclaimed)
        # Set once the kill is out, or just before its last and slowest path. On that path the
        # reports then hold back for REPORT_HOLD_S, or until _hold_over.
        self._reports_due = OpenOnceGate()
        self._hold_over = OpenOnceGate()
        # Set once the result of the kill is known and no child is left. The outcome waits for it,
        # and so does what the sampler sends beyond the file.
        self._kill_over = OpenOnceGate()
        # Set once every trip line is out, the watchdog has stopped waiting for them, or a stop won.
        self._settled = OpenOnceGate()
        # Opened by the trip or by stop(), whichever is first: either no kill ever begins, or stop()
        # knows of the trip and waits for it.
        self._decided = OpenOnceGate()
        self.stop_requested = False
        self._stop = OpenOnceGate()  # Only ends the sampler's wait between two samples.
        self._thread: UnwaitedThread | None = None
        # Resolved lazily while the host is healthy, so that tripping never has to fork.
        self._cgroup: str | None = None
        self._resolve_attempts = 0
        self._ask_again_at = 0.0  # Counts once EAGER_RESOLVE_ATTEMPTS are used up.
        self._resolver: UnwaitedThread | None = None  # The thread that asks who has the name.
        self._name_owner: str | None = None  # Who had it when Docker last said so.
        self._name_compared = False  # Whether that question needs no more asking.
        self._name_line: str | None = None  # What the logs are still to be told about it.
        self._reader: UnwaitedThread | None = None  # The thread that reads the record,
        self._read: list[str] = []  # and where it puts the ID.
        # The guarded container's full ID, the only target there is. Set once, on the sampler's thread
        # and before a sample is acted on, so that it cannot change during a trip.
        self._container_id: str | None = None
        self._seen_running = (
            False  # Whether Docker said after the kill that the container still runs.
        )
        self._refused = False  # Whether this stall has its line that nothing was stopped.
        self._notes: dict[str, UnwaitedThread] = {}  # The last thread that wrote a note, by log.
        self._name_checked = False  # Whether the file's thread has seen to the line about the name.
        # Whether this process may kill the container's cgroup, which takes root. Probed while healthy.
        self._direct_kill_ok: bool | None = None

    def start(self) -> bool:
        """Starts watching, unless the kernel does not expose PSI.

        The sampler is the guard, and the reports are optional: it alone hands out their threads,
        so if it cannot start, the error is the caller's and no report thread is left waiting.
        After a stop or a failed start the object is used up: another start() watches nothing.
        Returns False if PSI is unavailable, otherwise True: the watchdog is running, or a stop came
        first and there is nothing left to watch.
        """
        if read_memory_pressure_full() is None:
            return False
        if self.stop_requested:
            return True
        self._thread = UnwaitedThread(self._run, "psi-watchdog")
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

    def sampler_lost(self) -> bool:
        """True if the sampler has ended by itself: no trip, no stop, and nobody watches any more."""
        ended = self._thread is not None and not self._thread.is_alive()
        return ended and not self.tripped and not self.stop_requested

    def kill_failed(self) -> bool:
        """True once a trip is over, reports included, and no path reported a kill."""
        ended = self._thread is not None and not self._thread.is_alive()
        return ended and self.tripped and not self.killed

    def stop(self) -> None:
        """Stops watching. Safe to call whether or not the watchdog was started or has fired.

        No kill begins after this. A trip that has begun, visibly or not, first gets its last kill
        action and its reports out, for at most STOP_WAIT_S: the caller may be a process about to
        exit, and the threads end with it.
        """
        self.stop_requested = True
        if self._decided.set():
            self._settled.set()  # No trip will come; a second stop() has nothing to wait for.
        self._stop.set()
        if self._thread is None:
            return
        self._thread.join(timeout=self.sample_interval_s * 2)
        if self._thread.is_alive():
            self._settled.wait(STOP_WAIT_S)

    def _run(self) -> None:
        """Samples pressure until told to stop, killing the container if either rule fires.

        Everything in the loop is wrapped: an error that ends the thread would leave the rest of the
        load without its guard, while a lost sample costs one second. Should the thread end all the
        same, main() notices. The report threads come before the first sample, which may trip.
        """
        breach_started_at: float | None = None
        handed_out = False

        while not self.tripped and not self.stop_requested:
            try:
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

        Takes and returns the time since when avg10 has been over its limit, None if it is not.
        """
        self._identify()
        reading = read_memory_pressure_full()
        if reading is None:
            return None

        avg10, avg60 = reading

        # The sustained rule first: if it is already true, no amount of waiting on the spike
        # rule's clock is going to produce a better answer.
        if avg60 >= self.sustained_pct:
            self._act(TRIP_REASON_SUSTAINED, avg60, 60.0)
            return None

        if avg10 >= self.limit_pct:
            now = time.monotonic()
            if breach_started_at is None:
                return now
            if now - breach_started_at >= self.trip_duration_s:
                self._act(TRIP_REASON_SPIKE, avg10, now - breach_started_at)
            return breach_started_at

        # Below the limit: the clock resets. The fast rule is for sustained stalls, not for the
        # spikes a large sequential read produces on its way through, and the avg60 rule above is
        # what stops a well-timed dip from buying an unhealthy load free time.
        #
        # Also the moment to afford the one fork this class makes, the question who has the name, and
        # to find the cgroup, which keeps the trip path down to a file read and kill(2).
        self._refused = False
        self._resolve()
        return None

    def _act(self, reason: str, pressure: float, held_for_s: float) -> None:
        """Trips, or says once per stall that nothing was stopped, because no record says which container it is.

        A refusal decides nothing: the sampling goes on, and the next reading tries again.
        """
        if self._container_id is not None:
            self._trip(reason, pressure, held_for_s)
        elif not self._refused:
            self._refused = self._note(
                f"memory stalled {pressure:.0f}% of the last {held_for_s:.0f}s ({reason}); nothing "
                f"was stopped: {self._no_record()}"
            )

    def _no_record(self) -> str:
        """Says why there is no container to act on, and what makes one known."""
        return (
            f"there is no usable record of the container that the server start made as "
            f"'{self.container_name}' ({ContainerRecord.path(self.container_name)}), as after a start by "
            f"an older version or by hand. {CHECK_CONTAINER_ID}"
        )

    def _note(self, line: str) -> bool:
        """Adds a line to the trip file and the journal; True once a thread has it.

        Each has its own thread, because either may block for good and the sampler goes on. One that
        still blocks gets no second.
        """
        noted = False
        for log, report in (
            (FILE_REPORT, self._report_to_file),
            (JOURNAL_REPORT, self._report_to_journal),
        ):
            with contextlib.suppress(Exception):
                if log in self._notes and self._notes[log].is_alive():
                    continue
                self._notes[log] = UnwaitedThread(self._write_note, "psi-note", (report, line))
                self._notes[log].start()
                noted = True
        return noted

    @staticmethod
    def _write_note(report: Callable[[str], None], line: str) -> None:
        """Writes one line; a log that fails loses it."""
        with contextlib.suppress(Exception):
            report(line)

    def _identify(self) -> None:
        """Binds the container that the server start wrote down. Called before every reading.

        Also under pressure: the record was made with the container and cannot be about another one,
        however late it is read. Its disk may not answer, so it is read on a thread of its own, and the
        sample waits for RECORD_WAIT_S at most. The ID is bound once: a new server start has a new guard.
        """
        if self._container_id is not None:
            return
        # A thread that cannot start now is tried again with the next sample.
        with contextlib.suppress(Exception):
            if self._reader is None or not self._reader.is_alive():
                self._reader = UnwaitedThread(self._read_record, "psi-record")
                self._reader.start()
                self._reader.join(RECORD_WAIT_S)
        if self._read:
            self._container_id = self._read[0]
            self._resolve_attempts, self._name_compared = 0, False  # Now there is an ID to compare.

    def _read_record(self) -> None:
        """Puts the recorded ID into `_read`; nothing without one."""
        if container_id := ContainerRecord.read(self.container_name):
            self._read.append(container_id)

    def _resolve(self) -> None:
        """Finds the container's cgroup, and tells the logs if the name says something else than the record.

        Called only from healthy samples. Docker may not answer, so it is asked on a thread of its own
        while the sampling goes on, one question at a time. Its answer never makes a target.
        """
        if self._container_id is not None:
            self._find_cgroup(self._container_id)
        if self._name_line is not None and self._note(self._name_line):
            self._name_line = None
        if self._name_compared or (self._resolver is not None and self._resolver.is_alive()):
            return
        now = time.monotonic()
        if self._resolve_attempts >= EAGER_RESOLVE_ATTEMPTS and now < self._ask_again_at:
            return
        self._resolve_attempts += 1
        self._ask_again_at = now + RESOLVE_PAUSE_S
        # A thread that cannot start now is tried again with a later healthy sample.
        with contextlib.suppress(Exception):
            self._resolver = UnwaitedThread(
                self._compare_name, "psi-resolve", (self._container_id,)
            )
            self._resolver.start()

    def _compare_name(self, recorded: str | None) -> None:
        """Asks Docker who has the name now, and prepares the line if that is not the recorded one.

        Without a record it takes two answers with the same ID: Docker knows a new container a moment
        before its client has written the record.
        """
        question = ("inspect", "--type=container", "--format", "{{.Id}}", self.container_name)
        owner = self._ask_docker(*question)
        if not owner or not FULL_CONTAINER_ID.fullmatch(owner):
            return
        seen_before, self._name_owner = self._name_owner == owner, owner
        if recorded is None:
            if not seen_before or self._container_id is not None:
                return
            self._name_line = f"{owner} is not guarded: {self._no_record()}"
        elif owner != recorded:
            self._name_line = (
                f"'{self.container_name}' stands for another container ({owner}) than the one that the "
                f"server start made; only {recorded} is guarded"
            )
        self._name_compared = True

    def _find_cgroup(self, container_id: str) -> None:
        """Finds the container's cgroup, if it has not been found already."""
        if self._cgroup is not None:
            return
        for template in CGROUP_CANDIDATES:
            path = template.format(id=container_id)
            if pathlib.Path(path).exists():
                self._cgroup = path
                self._probe_direct_kill()
                # Read once, as the probe opens the other file: with both inodes warm the trip cannot
                # block on I/O that the stall has made slow.
                self._cgroup_empty()
                return

    @staticmethod
    def _ask_docker(*command: str) -> str | None:
        """Runs one `docker` question; subprocess.run ends it after its limit or an error."""
        try:
            result = subprocess.run(
                ["docker", *command],
                capture_output=True,
                text=True,
                timeout=DOCKER_INSPECT_TIMEOUT_S,
            )
        except (OSError, subprocess.SubprocessError):
            return None
        return result.stdout.strip() if result.returncode == 0 else None

    def _target(self) -> str:
        """The ID of the guarded container, the only thing that is ever acted on.

        Raises:
            LookupError: There is no record of it. Its name is no substitute.
        """
        if self._container_id is None:
            raise LookupError(f"the container '{self.container_name}' is not known")
        return self._container_id

    def _look_up(self, container: str) -> tuple[str, str] | None:
        """Asks dockerd over its socket for a container's ID and name; None without an answer."""
        # HTTP/1.0, so that the answer comes whole and ends with the connection.
        request = f"GET /containers/{container}/json HTTP/1.0\r\nHost: docker\r\n\r\n".encode()
        reply = bytearray()
        if not self._exchange(request, IDENTITY_LIMIT_S, reply, whole=True):
            return None
        head, _, body = bytes(reply).partition(b"\r\n\r\n")
        if not self._succeeded(head):
            return None
        try:
            answer = json.loads(body)
            return str(answer["Id"]), str(answer["Name"]).removeprefix("/")
        except (ValueError, KeyError, TypeError):
            return None

    def _name_moved(self) -> str | None:
        """The line for the record if the name now stands for a container other than the trip's.

        Asked after the kill, by the threads of the reports. None as well if nobody can say.
        """
        if self._container_id is None:
            return None
        now = self._look_up(self.container_name)
        if now is None or now[0] == self._container_id:
            return None
        return (
            f"'{self.container_name}' now stands for another container ({now[0]}); "
            f"only {self._container_id} was acted on"
        )

    def _probe_direct_kill(self) -> None:
        """Determines whether this process may kill the container's cgroup.

        Opening cgroup.kill asks the kernel the permission question and kills nothing: only a "1"
        written to it does. The answer is almost always no, because the file is root's and
        `ragon-admin` is not root; cgroup v1 and kernels before 5.14 do not have it at all. Knowing
        that in advance is what lets `_kill` choose a path that works.
        """
        try:
            os.close(os.open(f"{self._cgroup}/{CGROUP_KILL}", os.O_WRONLY))
            self._direct_kill_ok = True
        except OSError:
            self._direct_kill_ok = False

    def _cgroup_empty(self) -> bool:
        """True if no process is left in the container's cgroup; False as well if that is unknown."""
        if self._cgroup is None:
            return False
        try:
            events = pathlib.Path(f"{self._cgroup}/{CGROUP_EVENTS}").read_text(encoding="utf-8")
        except OSError as error:
            # Only an empty cgroup can be removed, and Docker does so once the container has ended.
            return error.errno in (errno.ENOENT, errno.ENODEV)
        return CGROUP_IS_EMPTY in events.splitlines()

    def _trip(self, reason: str, pressure: float, held_for_s: float) -> None:
        """Kills the container and waits a bounded time for the reports, unless a stop came first.

        `_kill` lets the reports out as soon as its kill is out; here they are due at the latest.
        `_decided` settles which came first; from there to `tripped` nothing needs memory.
        """
        reading = (reason, pressure, held_for_s)
        if self.stop_requested or not self._decided.set():
            return
        self._trip_reading = reading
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
        if not self._name_checked:
            self._name_to_file()

    def _start_reports(self) -> None:
        """Starts one waiting thread per report, except for those that have one.

        One each, so that a destination that never answers holds up only itself. They start with
        the watchdog, because a new thread needs memory; one that could not start is tried again
        once the kill is out or its last command runs. On the sampler thread only: with a second
        caller two threads could go to one report. Each is noted before it starts, so that it counts
        as soon as it runs, even if memory runs out after it began. Nobody waits for one to begin:
        one that dies as it starts has no thread, and one that is never let run costs its report.
        """
        with contextlib.suppress(Exception):
            for name in tuple(self._unclaimed):
                if self._has_thread(name):
                    continue
                thread = UnwaitedThread(self._await_report, "psi-report", (name,))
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
        if name == FILE_REPORT:
            self._name_checked = True
            self._kill_over.wait()
            self._name_to_file()

    def _name_to_file(self) -> None:
        """Adds to the trip file whether the name has moved to another container; errors end here."""
        with contextlib.suppress(Exception):
            if moved := self._name_moved():
                self._report_to_file(moved)

    def _send(self, name: str) -> None:
        """Sends the trip line to one destination, unless another thread has; errors end here.

        Whoever wrote the journal's trip line adds the outcome once the kill is over, and then
        whether the name has moved to another container. The file gets that from its own thread, or
        from the sampler after the trip. stop() waits for the trip lines only, not for this one.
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
            with contextlib.suppress(Exception):
                if moved := self._name_moved():
                    self._report_to_journal(moved)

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
        # Never claim a kill that did not happen: it sends the operator looking for a different
        # cause while the host freezes. Nor that it still runs, when Docker did not say so: a request
        # without an answer may have stopped it.
        state = "Whether the container still runs is not known."
        if self._seen_running:
            state = "The container is still running."
        sys.stdout.write(
            f"\n🛑 Memory stalled {pressure:.0f}% of the last {held_for_s:.0f}s ({reason}) "
            f"and no path to kill '{self.container_name}' reported success.\n"
            f"   {state} The host is still at risk. Kill it now:\n"
            f"     docker kill {self._container_id or self.container_name}\n"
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
            cls._command([executable, "add", f"psi-watchdog: {line}"], INBOX_TIMEOUT_S)

    @staticmethod
    def _command(
        argv: list[str],
        limit_s: float,
        meanwhile: Callable[[subprocess.Popen[bytes]], None] | None = None,
    ) -> bool:
        """Runs one command and ends it after limit_s. True if it succeeded in time.

        The limit counts from the launch, which has none; an error in the launch is the caller's.
        Once the child runs, nothing leaves before the loop that reaps it: an error in the optional
        `meanwhile` ends there, one in the wait or in ending the child takes another turn.
        """
        quiet = subprocess.DEVNULL
        deadline = time.monotonic() + limit_s
        kills = 0
        process = subprocess.Popen(argv, stdin=quiet, stdout=quiet, stderr=quiet)
        try:
            deadline = time.monotonic() + limit_s
            if meanwhile is not None:
                meanwhile(process)
        except Exception:  # noqa: BLE001, S110 - the child comes first
            pass
        while kills <= CHILD_KILLS:
            try:
                if kills:
                    process.kill()
                return process.wait(timeout=max(min(kills, 1), deadline - time.monotonic())) == 0
            except Exception:  # noqa: BLE001 - mostly TimeoutExpired
                kills += 1
        return False

    def _kill(self) -> bool:
        """Frees the container's memory as fast as the host allows. True if a path reports the kill.

        Three paths, in order of how much the host has to be working for them to succeed:

        1. A "1" written to the cgroup.kill of the container's own cgroup, whose folder has the full
           ID in its name. The kernel then kills what is in it, also what starts meanwhile, and no
           process outside. No fork, no daemon — but it takes root and cgroup v2. It counts once the
           cgroup is empty and stays so; otherwise the next paths have their turn as well.
        2. A kill request written to Docker's control socket. One connect and one small write, no
           process creation. This is the path that actually runs in normal use.
        3. The `docker` CLI. Forks and execs a large Go binary and waits on dockerd, which is the
           work least likely to be scheduled during a reclaim livelock — so it is the last resort.

        All of them, and the question at the end, are about the one container whose ID the server start
        wrote down. Without that ID nothing is done.

        Each path is tried once, and any error in it means that it did not kill, so that the next has
        its turn: memory that runs out in one is no reason to spare the container. The guards are
        plain `try` statements, because entering one needs no memory.

        Whether the container stopped after a request that got no answer, or that an error cut off,
        is asked only when the `docker` CLI could not kill it either.

        After path 1, dockerd has seen the processes die, not a stop, so `--restart unless-stopped`
        would reload the model on the host that just ran out of memory, with this watchdog already
        tripped. The memory is free by then, so turning the restart policy off may cost a fork. The
        reports are let out first: dockerd may never answer, and the guard may be stopped meanwhile.
        The same holds when the cgroup is found empty only after Docker had nothing left to kill.
        """
        if self._container_id is None:
            return False
        policy_off = False
        try:
            sent = bool(self._direct_kill_ok) and self._kill_cgroup()
        except Exception:  # noqa: BLE001 - any error means that this path did not kill
            sent = False
        if sent:
            self._release_reports()
            # At once: Docker decides on a restart as soon as it sees the container end. The rest of
            # what keeps it down waits until it has ended.
            with contextlib.suppress(Exception):
                policy_off = bool(self._docker_api(DOCKER_UPDATE_ACTION, DOCKER_NO_RESTART))
            if self._cgroup_emptied(CGROUP_EMPTY_LIMIT_S) and self._finish_direct_kill(policy_off):
                return True

        try:
            answer = self._kill_via_docker_socket()
        except Exception:  # noqa: BLE001 - as above; the request may have gone out, so None
            answer = None
        if answer:
            return True
        if self._docker_cli("kill"):
            return True
        if sent and self._cgroup_emptied(0.0) and self._finish_direct_kill(policy_off):
            return True
        # Only a question is left, and it may take DOCKER_INSPECT_TIMEOUT_S.
        self._release_reports()
        # `docker kill` also fails on a container that the unanswered request already stopped.
        return answer is None and self._docker_container_stopped()

    def _kill_cgroup(self) -> bool:
        """Has the kernel kill every process in the container's cgroup; True if there was one."""
        if self._cgroup_empty():
            return False
        kill = os.open(f"{self._cgroup}/{CGROUP_KILL}", os.O_WRONLY)
        try:
            return os.write(kill, b"1") == 1
        finally:
            os.close(kill)

    def _cgroup_emptied(self, limit_s: float) -> bool:
        """Waits up to limit_s for the cgroup to be empty; an error counts as not empty."""
        deadline = time.monotonic() + limit_s
        while True:
            try:
                if self._cgroup_empty():
                    return True
            except Exception:  # noqa: BLE001, S110 - asked again until the deadline
                pass
            if time.monotonic() >= deadline:
                return False
            time.sleep(CGROUP_EMPTY_PAUSE_S)

    def _finish_direct_kill(self, policy_off: bool) -> bool:
        """Keeps the container down; False if Docker had started it again all the same.

        An error in keeping it down does not undo the kill.
        """
        try:
            self._keep_down(policy_off)
        except Exception:  # noqa: BLE001 - not from its last step, which is thus still to come
            self._docker_cli("update", "--restart=no")
        deadline = time.monotonic() + STAYS_DOWN_S
        while self._cgroup_emptied(0.0):
            if time.monotonic() >= deadline:
                return True
            time.sleep(CGROUP_EMPTY_PAUSE_S)
        return False

    def _keep_down(self, policy_off: bool) -> None:
        """Turns off the container's restart policy after its processes were killed behind dockerd.

        Where update rollback is set up the policy is off already, and the kill is written down for the
        service that starts the containers there. Then through the `docker` CLI, unless the request over
        the control socket has turned the policy off; and all of it, that request included, again while
        Docker has yet to notice that the container ended or does not say its name. A stop that could
        not be written down gets a line of its own. No other failure is reported: the kill itself
        already succeeded, and nothing more can be done for the host here.
        """
        written = not ContainerRestart.stops_are_written()
        deadline = time.monotonic() + RESTART_POLICY_LIMIT_S
        for pause in (0.0, *RESTART_POLICY_PAUSES_S):
            if pause and time.monotonic() + pause > deadline:
                break
            time.sleep(pause)
            written = written or self._write_stop()
            if pause and not policy_off:
                policy_off = bool(self._docker_api(DOCKER_UPDATE_ACTION, DOCKER_NO_RESTART))
            policy_off = policy_off or self._docker_cli("update", "--restart=no")
            if written and policy_off:
                return
        if not written:
            self._note(
                f"the stop of {self._target()} was not written down: its present name is not known, "
                f"so the service that starts the containers may start it again"
            )

    def _write_stop(self) -> bool:
        """Writes the stop down under the name that the killed container has now, as Docker says.

        The service goes by names. False if Docker does not say it: the name the container is guarded
        under may stand for another one by now, which would then stay down in its place.
        """
        try:
            killed = self._look_up(self._target())
        except Exception:  # noqa: BLE001 - as without an answer
            return False
        if killed is None or killed[0] != self._target():
            return False
        ContainerRestart.write_stop(killed[1])
        return True

    def _docker_cli(self, *command: str) -> bool:
        """Runs one `docker` command about the container for up to 30 s; True if it succeeded.

        It may hang with the host, so the reports go out beside it: at once if the kill is already
        out, otherwise REPORT_HOLD_S after it began. Report threads that could not start before are
        tried again only when the command runs, so that they never hold up a kill. No error in the
        reports keeps the command from running or from its deadline.
        """
        self._reports_due.set()
        try:
            argv = ["docker", *command, self._target()]
            return self._command(argv, DOCKER_CLI_LIMIT_S, self._report_beside)
        except Exception:  # noqa: BLE001 - it could not be started
            return False

    def _report_beside(self, command: subprocess.Popen[bytes]) -> None:
        """Hands out the missing report threads, and lets the reports out if the command hangs."""
        try:
            self._start_reports()
            command.wait(timeout=0 if self._hold_over.is_set() else REPORT_HOLD_S)
        except Exception:  # noqa: BLE001 - mostly TimeoutExpired
            self._release_reports()

    def _kill_via_docker_socket(self) -> bool | None:
        """Asks dockerd to SIGKILL the container, without forking; returns as `_docker_api`."""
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

        Hand-rolled instead of an HTTP client library, to make exactly one connect and one write
        while the machine is stalling. Connect, send and reply share DOCKER_REQUEST_LIMIT_S.

        Args:
            action: The path after `/containers/<target>/`, with its query.
            body: A JSON body, or none.

        Returns:
            Optional[bool]: True if dockerd answered 2xx, None if the whole request was sent and
            no answer came in time, False otherwise.
        """
        headers = f"POST /containers/{self._target()}/{action} HTTP/1.1\r\nHost: docker\r\n"
        if body:
            headers += f"Content-Type: application/json\r\nContent-Length: {len(body)}\r\n"
        request = f"{headers}Connection: close\r\n\r\n".encode() + body

        reply = bytearray()
        # b'HTTP/1.1 204 No Content' on a kill; 404 if it already exited, which is not a failure
        # of this watchdog but is not a kill either.
        return self._exchange(request, DOCKER_REQUEST_LIMIT_S, reply) and self._succeeded(
            bytes(reply)
        )

    @staticmethod
    def _succeeded(reply: bytes) -> bool:
        """True if an HTTP reply begins with a 2xx status."""
        parts = reply.split(b" ", HTTP_STATUS_SPLITS)
        if len(parts) < HTTP_STATUS_PARTS or not parts[1].isdigit():
            return False
        return HTTP_OK_MIN <= int(parts[1]) < HTTP_OK_END

    def _exchange(
        self, request: bytes, limit_s: float, reply: bytearray, whole: bool = False
    ) -> bool | None:
        """Sends one request to dockerd's socket and puts its reply into `reply`.

        Args:
            request: The whole request.
            limit_s: The limit for connect, send and reply together.
            reply: Gets the first bytes, which hold the status.
            whole: Read on until dockerd closes the connection.

        Returns:
            Optional[bool]: True with a reply, None if the whole request was sent and no reply came
            in time, False otherwise.
        """
        sock_path = self._docker_socket_path()
        if sock_path is None:
            return False

        af_unix = getattr(socket, "AF_UNIX", None)
        if af_unix is None:
            return False

        deadline = time.monotonic() + limit_s

        def _limit(sock: socket.socket) -> None:
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError
            sock.settimeout(left)

        sent = False
        try:
            with socket.socket(af_unix, socket.SOCK_STREAM) as sock:
                _limit(sock)
                sock.connect(sock_path)
                _limit(sock)
                sock.sendall(request)
                sent = True
                _limit(sock)
                more = sock.recv(REPLY_CHUNK if whole else 64)
                reply += more
                while whole and more:
                    _limit(sock)
                    more = sock.recv(REPLY_CHUNK)
                    reply += more
        except TimeoutError:
            return None if sent else False
        except OSError:
            return False
        return True

    def _docker_container_stopped(self) -> bool:
        """Checks the same container on the same socket after a kill request got no answer."""
        host = f"unix://{self._docker_socket_path()}"
        question = ("inspect", "--format", "{{.State.Running}}", self._target())
        answer = self._ask_docker("--host", host, *question)
        self._seen_running = answer == DOCKER_RUNNING
        return answer == DOCKER_NOT_RUNNING


def main(argv: list[str] | None = None) -> int:
    """Runs the watchdog in the foreground, as the `ragon-psi-guard` user unit does.

    Args:
        argv (Optional[List[str]]): The container name; defaults to `sys.argv[1:]`.

    Returns:
        int: 0 when stopped or on a kernel without PSI, 1 when the watchdog fired, 2 on a usage error
        or when PSI cannot be read this time, EXIT_SAMPLER_LOST when nobody watches any more.
        After a kill it stays until it is stopped;
        after one that failed it ends by itself, so that the unit starts the guard again. The new
        one reads the same record, and so acts on the same container, also under pressure.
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
            # Such a kernel stays without until the next boot. Every unit file, also one of an older
            # release, starts the guard again after any status but 0.
            return 0 if _kernel_lacks_psi() else 2
        while not watchdog.stop_requested:
            with contextlib.suppress(Empty):
                stop_asked.get(timeout=SAMPLER_CHECK_S)
            if watchdog.sampler_lost():
                sys.stdout.write("the memory watchdog stopped sampling; it has to start again\n")
                return EXIT_SAMPLER_LOST
            if watchdog.kill_failed():
                break  # Without a word: the reports are out, and the journal may be what blocks.
    finally:
        watchdog.stop()  # Also after an error: a trip under way gets its kill and its reports out.
    return 1 if watchdog.tripped else 0


if __name__ == "__main__":
    raise SystemExit(main())
