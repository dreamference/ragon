"""The order of the memory watchdog's start, kill, reports and stop, one test or more per state.

The rule: the sampler starts before the reports; the kill comes before every report; the reports
wait for nothing after the kill; only the outcome waits for the result. A stop during a trip
leaves the kill's last action and the record behind. The trip file gets the first report thread. Only
without any does the sampler write it, and nothing else while a kill action or a command is pending;
what else has no thread follows when every child is gone.
"""

import contextlib
import inspect
import io
import itertools
import os
import signal
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler
from pathlib import Path
from types import SimpleNamespace

import pytest
from psi_threads import current_name, running, write_record

from dreamference.vllm_server import psi_guard_unit, psi_watchdog
from dreamference.vllm_server.psi_watchdog import MemoryPressureWatchdog
from dreamference.vllm_server.unwaited_thread import UnwaitedThread

NOTHING = {"journal": 0, "file": 0, "inbox": 0}
ONCE = {"journal": 1, "file": 1, "inbox": 1}
TARGET_PIDS = (99990001, 99990002)  # Above any pid the kernel gives out.
FILE_ONLY = {**NOTHING, "file": 1}
TRIP = "memory stalled 27%"
SOON_S = 3.0
STOP_LIMIT_S = 14.0  # A stop during a trip in the tests with real limits.

linux_only = pytest.mark.skipif(sys.platform != "linux", reason="Linux processes and FIFOs")


class Child:
    """A child process that ends when `release` is set or when it is killed."""

    def __init__(self, argv, release, status=0):
        self.argv, self.release, self.status = argv, release, status
        self.killed = self.reaped = False

    def wait(self, timeout):
        if not self.killed and not self.release.wait(timeout):
            raise subprocess.TimeoutExpired(self.argv, timeout)
        self.reaped = True
        return -signal.SIGKILL if self.killed else self.status

    def kill(self):
        self.killed = True


class Host:
    """Stand-ins for kill(2), dockerd's socket, the `docker` command and the three destinations."""

    def __init__(self, monkeypatch, home, route):
        monkeypatch.setenv("HOME", str(home))
        monkeypatch.setenv("USERPROFILE", str(home))
        self.log = home / ".local/state/ragon/psi-trips.log"
        self.out = io.StringIO()
        self.notices = []
        self.actions = []  # (what, the target it names, the record at that moment)
        self.answers = {"api kill": route == "socket", "api update": False}
        self.status = 0  # The exit status of every `docker` command.
        self.hangs = {}  # what -> set once it hangs
        self.release = threading.Event()
        self.children = []  # Those that do not end by themselves.
        self.pressure = threading.Event()
        self.sampling = threading.Event()  # The sampler is at its first sample or past it.
        self.outcomes = []
        self.guard = guard = MemoryPressureWatchdog(
            "model", sample_interval_s=0.01, on_trip=lambda *trip: self.outcomes.append(trip)
        )
        guard._container_id = "original-id"
        guard._direct_kill_ok = route == "direct"
        monkeypatch.setattr(guard, "_read_cgroup_pids", lambda: list(TARGET_PIDS))
        monkeypatch.setattr(guard, "_resolve", lambda *_: None)
        monkeypatch.setattr(guard, "_docker_api", self._api)
        # No answer about names; test_psi_watchdog_paths.py has the trips with one.
        monkeypatch.setattr(guard, "_look_up", lambda container: None)
        monkeypatch.setattr(psi_watchdog, "sys", SimpleNamespace(stdout=self.out))
        kill = os.kill
        monkeypatch.setattr(
            psi_watchdog.os,
            "kill",
            lambda pid, sig: self._act("signal", pid) if pid in TARGET_PIDS else kill(pid, sig),
        )
        # One try at the restart policy, unless a test asks for more.
        monkeypatch.setattr(psi_watchdog, "RESTART_POLICY_PAUSES_S", ())
        monkeypatch.setattr(psi_watchdog.subprocess, "run", self._docker)
        monkeypatch.setattr(psi_watchdog.subprocess, "Popen", self._popen)
        monkeypatch.setattr(psi_watchdog, "which", lambda command: command)
        monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", self._read_pressure)

    def record(self):
        """How often each destination has the trip line."""
        return {
            "journal": self.out.getvalue().count(TRIP),
            # is_file(): reading a FIFO would let a stalled writer go on.
            "file": self.log.read_text().count(TRIP) if self.log.is_file() else 0,
            "inbox": len(self.notices),
        }

    def hang(self, what):
        self.hangs[what] = threading.Event()
        return self.hangs[what]

    def did(self):
        return [what for what, _, _ in self.actions]

    def start(self):
        """Starts the guard and waits until it has tried to hand out its report threads."""
        assert self.guard.start()
        assert self.sampling.wait(10)

    def trip(self):
        self.start()
        self.pressure.set()

    def end(self):
        """Lets everything go on and waits for it, so that no thread meets the next stand-ins."""
        self.release.set()
        if self.guard._thread is None:
            return
        self.guard.stop_requested = True
        self.guard._stop.set()
        self.guard._thread.join(timeout=10)  # First: until it ends it may add report threads.
        for thread in (self.guard._thread, *self.guard._report_threads.values()):
            if thread is None:
                continue
            thread.join(timeout=10)
            assert not thread.is_alive()

    def _read_pressure(self):
        if current_name() == "psi-watchdog":
            self.sampling.set()
        return (0.0, 27.0) if self.pressure.is_set() else (0.0, 0.0)

    def _act(self, what, target):
        self.actions.append((what, target, self.record()))
        if what in self.hangs:
            self.hangs[what].set()
            self.release.wait(30)

    def _api(self, action, body=b""):
        what = "api " + action.partition("?")[0]
        self._act(what, self.guard._container_id)
        return self.answers[what]

    def _docker(self, argv, **kwargs):
        what = next(word for word in argv if word in ("kill", "update", "inspect"))
        self._act(what, argv[-1])
        self._launch(what)
        return SimpleNamespace(returncode=self.status, stdout="")

    def _popen(self, argv, **kwargs):
        if argv[0] != "docker":
            return self._inbox(argv, **kwargs)
        # The command runs from here on; only waiting for it can hang.
        self.actions.append((argv[1], argv[-1], self.record()))
        self._launch(argv[1])
        if argv[1] not in self.hangs:
            return SimpleNamespace(wait=lambda timeout: self.status)
        self.children.append(Child(argv, self.release, self.status))
        self.hangs[argv[1]].set()
        return self.children[-1]

    def _launch(self, what):
        """Starting a program reads it from disk; no limit covers that, and there is no child yet."""
        if f"{what} launch" in self.hangs:
            self.hangs[f"{what} launch"].set()
            self.release.wait(30)

    def _inbox(self, argv, **kwargs):
        self.notices.append(argv)
        return SimpleNamespace(wait=lambda **kwargs: 0)


@pytest.fixture
def host(monkeypatch, tmp_path, request):
    stand_in = Host(monkeypatch, tmp_path, getattr(request, "param", "direct"))
    yield stand_in
    stand_in.end()


def _within(seconds, check):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline and not check():
        time.sleep(0.01)
    return check()


def _waiting_reports():
    return [thread for thread in running() if thread.name == "psi-report"]


def _limit_threads(monkeypatch, refuse):
    """Lets Thread.start() raise, as it does without room for a stack, where `refuse` says so."""
    start = UnwaitedThread.start

    def limited(thread):
        if refuse(thread):
            raise RuntimeError("can't start new thread")
        start(thread)

    monkeypatch.setattr(UnwaitedThread, "start", limited)


# Start


def test_a_sampler_that_cannot_start_leaves_nothing_waiting(monkeypatch, host):
    before = set(_waiting_reports())
    _limit_threads(monkeypatch, lambda thread: thread.name == "psi-watchdog")

    with pytest.raises(RuntimeError, match="can't start new thread"):
        host.guard.start()

    assert set(_waiting_reports()) <= before
    host.guard.stop()  # The caller's cleanup still works.
    assert not host.guard.tripped


@pytest.mark.parametrize("refusals", [1, 3, 1000], ids=["once", "until the kill", "always"])
@pytest.mark.parametrize("host", ["direct", "socket", "fallback"], indirect=True)
def test_report_threads_that_cannot_start_cost_neither_kill_nor_report(monkeypatch, host, refusals):
    left = [refusals]

    def refuse(thread):
        if thread.name != "psi-report" or not left[0]:
            return False
        left[0] -= 1
        return True

    _limit_threads(monkeypatch, refuse)
    host.trip()
    host.guard._thread.join(timeout=10)

    assert host.guard.killed
    assert host.actions[0][2] == NOTHING
    assert host.record() == ONCE
    assert len(host.outcomes) == 1


SMALL_PROCESS = """
import resource, sys, threading
from pathlib import Path
from dreamference.vllm_server import psi_watchdog

psi_watchdog.read_memory_pressure_full = lambda: (0.0, 27.0)
threading.stack_size(4 << 20)
guard = psi_watchdog.MemoryPressureWatchdog("stand-in")
guard._container_id = "container-id"
killed = threading.Event()
guard._kill = lambda: killed.set() or True
status = Path("/proc/self/status").read_text().splitlines()
size = int(next(line for line in status if line.startswith("VmSize:")).split()[1]) * 1024
resource.setrlimit(resource.RLIMIT_AS, (size + (7 << 20), size + (7 << 20)))
assert guard.start()
assert killed.wait(5)
guard.stop()
"""


@linux_only
def test_the_last_free_thread_goes_to_the_sampler(tmp_path):
    # 7 MiB of address space and 4 MiB per stack: room for one thread, in that process alone.
    result = subprocess.run(
        [sys.executable, "-c", SMALL_PROCESS],
        capture_output=True,
        text=True,
        timeout=30,
        env={"HOME": str(tmp_path), "PATH": "/nonexistent", "MALLOC_ARENA_MAX": "1"},
        cwd=Path(__file__).parents[1],
    )
    assert result.returncode == 0, result.stderr


def test_the_sampler_hands_out_every_report_thread_before_its_first_sample(monkeypatch, host):
    start, handed_out, at_first_sample = UnwaitedThread.start, [], []
    read = psi_watchdog.read_memory_pressure_full

    def noted(thread):
        if thread.name == "psi-report":
            handed_out.append(current_name())
        start(thread)

    def sample():
        if current_name() == "psi-watchdog":
            at_first_sample.append(len(handed_out))
        return read()

    monkeypatch.setattr(UnwaitedThread, "start", noted)
    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", sample)
    host.pressure.set()
    assert host.guard.start()
    host.guard._thread.join(timeout=10)

    assert handed_out == ["psi-watchdog"] * 3
    assert at_first_sample == [3]
    assert host.guard.killed
    assert host.record() == ONCE
    assert len(host.outcomes) == 1


@pytest.mark.parametrize("error", [OSError, ValueError, MemoryError])
@pytest.mark.parametrize("host", ["direct", "fallback"], indirect=True)
def test_no_error_from_a_report_thread_costs_the_kill_or_a_report(monkeypatch, host, error):
    start = UnwaitedThread.start

    def broken(thread):
        if thread.name == "psi-report":
            raise error("stand-in")
        start(thread)

    monkeypatch.setattr(UnwaitedThread, "start", broken)
    host.trip()
    host.guard._thread.join(timeout=10)

    assert host.guard.killed
    assert host.record() == ONCE
    assert len(host.outcomes) == 1


def _fail_once(monkeypatch, owner, name, error=MemoryError, after=False):
    """The next call of owner.name on the sampler thread raises, before or after its work."""
    real, failed = getattr(owner, name), []

    def once(*args, **kwargs):
        if failed or current_name() != "psi-watchdog":
            return real(*args, **kwargs)
        failed.append(name)
        if after:
            real(*args, **kwargs)
        raise error("stand-in")

    monkeypatch.setattr(owner, name, once)
    return failed


def _refuses_memory_once(failed):
    class Refusing(dict):
        """Refuses the first store of a new name, and the first copy of the names."""

        def __setitem__(self, name, value):
            if name not in self and "store" not in failed:
                failed.append("store")
                raise MemoryError
            super().__setitem__(name, value)

        def __iter__(self):
            if "names" not in failed:
                failed.append("names")
                raise MemoryError
            return super().__iter__()

    return Refusing


@pytest.mark.parametrize("host", ["direct", "fallback"], indirect=True)
def test_noting_a_report_thread_needs_no_memory(host):
    # A store under a new name may have to grow the dictionary; under a known one it does not.
    failed = ["names"]
    host.guard._report_threads = _refuses_memory_once(failed)(host.guard._report_threads)
    host.trip()
    host.guard._thread.join(timeout=10)

    assert failed == ["names"]
    assert host.guard.killed and host.record() == ONCE


@pytest.mark.parametrize("when", ["first", "retry"])
@pytest.mark.parametrize("host", ["direct", "fallback"], indirect=True)
def test_a_hand_out_that_cannot_list_the_reports_costs_nothing(monkeypatch, host, when):
    failed = ["store", "names"] if when == "retry" else ["store"]
    host.guard._unclaimed = _refuses_memory_once(failed)(host.guard._unclaimed)
    host.start()
    if when == "retry":
        failed.remove("names")
    host.pressure.set()
    host.guard._thread.join(timeout=10)

    assert "names" in failed
    assert host.guard.killed and host.record() == ONCE
    assert len(host.outcomes) == 1


@pytest.mark.parametrize("step", ["_start_reports", "_sample"])
def test_no_error_ends_the_sampler(monkeypatch, host, step):
    failed = _fail_once(monkeypatch, host.guard, step)
    host.trip()
    host.guard._thread.join(timeout=10)

    assert failed
    assert host.guard.killed and host.record() == ONCE


def test_an_error_out_of_the_wait_between_samples_does_not_end_the_sampler(monkeypatch, host):
    failed = _fail_once(monkeypatch, host.guard._stop, "wait")
    host.start()
    assert _within(SOON_S, lambda: failed)
    host.pressure.set()
    host.guard._thread.join(timeout=10)

    assert host.guard.killed and host.record() == ONCE


@pytest.mark.parametrize("host", ["direct", "fallback"], indirect=True)
def test_a_report_thread_that_runs_despite_an_error_gets_no_second(monkeypatch, host):
    # Memory can run out between the new thread's start and the return from start().
    start, ran = UnwaitedThread.start, []

    def runs_and_raises(thread):
        name = thread.name == "psi-report" and thread._args[0]  # Gone when the thread has ended.
        start(thread)
        if name:
            ran.append(name)
            if len(ran) == 1:
                raise MemoryError

    monkeypatch.setattr(UnwaitedThread, "start", runs_and_raises)
    host.trip()
    host.guard._thread.join(timeout=10)

    assert ran == ["file", "journal", "inbox"]
    assert host.guard.killed and host.record() == ONCE


def test_the_report_of_a_thread_that_died_is_still_sent(monkeypatch, host):
    real, died = host.guard._await_report, []

    def dies(name):
        if name in died:
            real(name)
        died.append(name)

    monkeypatch.setattr(host.guard, "_await_report", dies)
    host.start()
    assert _within(SOON_S, lambda: len(died) == 3)
    assert _within(SOON_S, lambda: not any(map(host.guard._has_thread, NOTHING)))
    host.pressure.set()
    host.guard._thread.join(timeout=10)

    assert host.record() == ONCE


# A stop that comes first


def test_a_stop_before_the_start_makes_no_thread(monkeypatch, host):
    made = []
    _limit_threads(monkeypatch, lambda thread: made.append(thread.name))
    host.pressure.set()
    host.guard.stop_requested = True

    assert host.guard.start()
    assert made == []
    host.guard.stop()
    assert not host.guard.tripped


@pytest.mark.parametrize("asked_by", ["handler", "stop"])
def test_a_stop_before_a_sample_takes_none(monkeypatch, host, asked_by):
    # As the sampler begins to run, and again between two samples.
    for guard in (host.guard, MemoryPressureWatchdog("model", sample_interval_s=0.01)):
        samples = []

        def sample(breach, guard=guard, samples=samples):
            samples.append(breach)
            guard.tripped = len(samples) > 3  # Ends a sampler that does not look.
            _ask(guard, asked_by)

        monkeypatch.setattr(guard, "_sample", sample)
        if guard is host.guard:
            _ask(guard, asked_by)
        guard._run()
        assert len(samples) == (guard is not host.guard)
        assert _within(SOON_S, lambda guard=guard: not any(map(guard._has_thread, NOTHING)))


def _ask(guard, asked_by):
    if asked_by == "handler":
        guard.stop_requested = True
    else:  # From another thread, because stop() waits for the sampler, which may be asking here.
        threading.Thread(target=guard.stop, daemon=True).start()
        assert guard._stop.wait(SOON_S)


@pytest.mark.parametrize("asked_by", ["handler", "stop"])
@pytest.mark.parametrize("rule", [(0.0, 27.0), (75.0, 0.0)], ids=["avg60", "avg10"])
def test_a_stop_while_the_pressure_is_read_prevents_the_kill(monkeypatch, host, asked_by, rule):
    def read():
        if current_name() == "psi-watchdog":
            _ask(host.guard, asked_by)
        return rule

    host.guard.trip_duration_s = 0.0
    monkeypatch.setattr(host.guard, "_run", lambda: host.guard._sample(0.0))
    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", read)
    assert host.guard.start()
    host.guard._thread.join(timeout=10)

    assert not host.guard.tripped
    assert host.actions == [] and host.record() == NOTHING


def test_a_stop_after_the_kill_began_takes_nothing_back(host):
    killing = host.hang("signal")
    host.trip()
    assert killing.wait(SOON_S)
    host.guard.stop_requested = True
    host.release.set()
    host.guard.stop()

    assert host.record() == ONCE
    host.guard._thread.join(timeout=10)  # `killed` comes after the restart policy.
    assert host.guard.killed


def _statements_before_the_kill():
    """The lines of `_trip` from its first statement to the one that kills, on the way there."""
    source, first = inspect.getsourcelines(MemoryPressureWatchdog._trip)
    kill = first + next(i for i, line in enumerate(source) if "self._kill()" in line)
    lines = {line for *_, line in MemoryPressureWatchdog._trip.__code__.co_lines() if line}
    lines -= {first + i for i, line in enumerate(source) if line.strip() == "return"}
    return sorted(line for line in lines if first < line <= kill)


def _pause_the_trip(monkeypatch, line):
    """Holds the sampler just before one line of `_trip`; returns (it is there, let it go on)."""
    paused, go_on = threading.Event(), threading.Event()

    def trace(frame, event, _):
        if frame.f_code is not MemoryPressureWatchdog._trip.__code__:
            return None
        if event == "line" and frame.f_lineno == line and not paused.is_set():
            paused.set()
            go_on.wait(10)
        return trace

    monkeypatch.setattr(threading, "_trace_hook", trace)  # As threading.settrace, but undone.
    return paused, go_on


def test_a_stop_during_any_statement_of_a_trip_prevents_the_kill_or_waits_for_it(
    monkeypatch, tmp_path
):
    kills = []
    for number, line in enumerate(_statements_before_the_kill()):
        (tmp_path / str(number)).mkdir()
        with monkeypatch.context() as patch:
            host = Host(patch, tmp_path / str(number), "socket")
            paused, go_on = _pause_the_trip(patch, line)
            try:
                host.trip()
                assert paused.wait(SOON_S)
                resume = threading.Timer(0.3, go_on.set)  # stop() joins the sampler for 0.02 s.
                resume.start()
                host.guard.stop()
                at_return = host.did(), host.record()
                resume.join()
            finally:
                go_on.set()
                host.end()
            assert at_return == (host.did(), host.record()), f"line {line}: it acted after the stop"
            assert host.record() == (ONCE if host.did() else NOTHING)
            assert host.guard.tripped == bool(host.did())
            kills.append(host.did())
    assert kills[0] == [] and kills[-1] == ["api kill"]
    assert kills == sorted(kills)  # One statement decides; from there on the trip has won.


def test_a_stop_waits_only_so_long_for_a_trip_that_stands_still(monkeypatch, host):
    monkeypatch.setattr(psi_watchdog, "STOP_WAIT_S", 0.5)
    for line in _statements_before_the_kill():
        guard = MemoryPressureWatchdog("model", sample_interval_s=0.01)
        guard._container_id = "original-id"
        monkeypatch.setattr(guard, "_look_up", lambda container: None)
        monkeypatch.setattr(guard, "_kill", lambda: True)
        monkeypatch.setattr(guard, "_unclaimed", {})
        paused, go_on = _pause_the_trip(monkeypatch, line)
        host.pressure.set()
        try:
            assert guard.start() and paused.wait(SOON_S)
            stopper = threading.Thread(target=guard.stop, daemon=True)
            stopper.start()
            stopper.join(SOON_S)
            assert not stopper.is_alive(), f"line {line}"
        finally:
            go_on.set()
            guard._thread.join(timeout=10)


def test_a_second_stop_does_not_wait_for_a_trip_that_cannot_come(monkeypatch, host):
    asked, answer = threading.Event(), threading.Event()

    def unanswered(*question):
        asked.set()
        answer.wait(10)

    monkeypatch.setattr(host.guard, "_resolve", MemoryPressureWatchdog._resolve.__get__(host.guard))
    monkeypatch.setattr(host.guard, "_ask_docker", unanswered)
    host.guard._container_id = None
    host.start()
    assert asked.wait(SOON_S)
    began = time.monotonic()
    host.guard.stop()
    host.guard.stop()
    took = time.monotonic() - began
    answer.set()

    assert took < SOON_S  # STOP_WAIT_S is 12.5 s.


def test_a_sampler_that_runs_although_its_start_failed_kills_nothing(monkeypatch, host):
    # The caller was told that nobody watches, and it may never call stop().
    start, go = UnwaitedThread.start, threading.Event()
    run = host.guard._run
    monkeypatch.setattr(host.guard, "_run", lambda: go.wait(10) and run())

    def runs_and_raises(thread):
        start(thread)
        if thread.name == "psi-watchdog":
            raise MemoryError

    monkeypatch.setattr(UnwaitedThread, "start", runs_and_raises)
    host.pressure.set()
    with pytest.raises(MemoryError):
        host.guard.start()
    sampler = host.guard._thread
    assert sampler is not None  # stop() waits for it.
    go.set()
    sampler.join(timeout=10)

    assert not sampler.is_alive()
    assert not host.guard.tripped and host.actions == []


# The foreground guard


@pytest.fixture
def foreground(monkeypatch, host):
    """main() with the stand-in guard; gives its SIGTERM handler."""
    handlers = {}
    monkeypatch.setattr(psi_watchdog.signal, "signal", handlers.__setitem__)
    monkeypatch.setattr(psi_watchdog, "MemoryPressureWatchdog", lambda *args, **kwargs: host.guard)
    monkeypatch.setattr(psi_watchdog, "SAMPLER_CHECK_S", 0.05, raising=False)
    return lambda: handlers[signal.SIGTERM]()


def _main_in_a_thread():
    """Runs main() where a test can give up on it; gives its exit code or its error."""
    codes = []

    def run():
        try:
            codes.append(psi_watchdog.main(["m"]))
        except MemoryError as error:
            codes.append(error)

    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    return thread, codes


def test_the_foreground_guard_exits_with_an_error_when_its_sampler_ends(
    monkeypatch, host, foreground
):
    monkeypatch.setattr(host.guard, "_run", lambda: None)
    thread, codes = _main_in_a_thread()
    thread.join(timeout=SOON_S)
    if not codes:
        foreground()
    thread.join(timeout=10)

    assert codes == [psi_watchdog.EXIT_SAMPLER_LOST]
    assert codes[0] not in (0, 1, 2)
    assert "stopped sampling" in host.out.getvalue()


@pytest.mark.parametrize("host", ["fallback"], indirect=True)
def test_the_foreground_guard_ends_after_a_failed_kill_so_that_its_unit_starts_it_again(
    host, foreground
):
    host.status = 1  # `docker kill` fails too, and the pressure goes on.
    host.pressure.set()
    thread, codes = _main_in_a_thread()
    thread.join(timeout=SOON_S)
    ended_by_itself = not thread.is_alive()
    foreground()
    thread.join(timeout=10)

    assert host.guard.tripped and not host.guard.killed
    assert ended_by_itself, "the unit stays active and nobody samples"
    assert codes == [1]  # Restart=on-failure
    assert host.record() == ONCE
    assert "no path to kill" in host.out.getvalue()


@pytest.mark.parametrize("tripped", [False, True], ids=["watching", "tripped"])
def test_the_foreground_guard_stays_until_it_is_stopped(host, foreground, tripped):
    if tripped:
        host.pressure.set()
    thread, codes = _main_in_a_thread()
    assert _within(SOON_S, lambda: host.sampling.is_set())
    if tripped:
        assert _within(SOON_S, lambda: host.record() == ONCE)
        host.guard._thread.join(timeout=10)
    time.sleep(0.3)  # Several looks at the sampler.
    assert codes == []
    foreground()
    thread.join(timeout=10)

    assert codes == [int(tripped)]


def test_a_stop_during_the_foreground_start_exits_without_an_error(monkeypatch, host, foreground):
    def read():
        foreground()
        return 0.0, 27.0

    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", read)
    thread, codes = _main_in_a_thread()
    thread.join(timeout=10)

    assert codes == [0]
    assert host.actions == [] and host.out.getvalue() == ""


def test_the_stop_is_known_even_if_the_handler_cannot_queue_it(monkeypatch, host, foreground):
    class Full:
        def put(self, item):
            raise MemoryError

    monkeypatch.setattr(psi_watchdog, "SimpleQueue", Full)

    def start():
        with pytest.raises(MemoryError):
            foreground()
        return True

    monkeypatch.setattr(host.guard, "start", start)
    assert psi_watchdog.main(["model"]) == 0


def test_an_error_in_the_foreground_guard_lets_a_trip_finish(monkeypatch, host, foreground):
    class Broken:
        def get(self, timeout):
            assert killing.wait(SOON_S)
            threading.Timer(0.3, host.release.set).start()
            raise MemoryError

    monkeypatch.setattr(psi_watchdog, "SimpleQueue", Broken)
    killing = host.hang("signal")
    host.pressure.set()
    thread, codes = _main_in_a_thread()
    thread.join(timeout=10)

    assert [type(code) for code in codes] == [MemoryError]
    assert host.record() == ONCE
    host.guard._thread.join(timeout=10)  # `killed` comes after the restart policy.
    assert host.guard.killed


# Stop without a trip


def test_the_guard_stopped_without_a_trip_ends_every_thread(monkeypatch, host):
    handlers = {}
    monkeypatch.setattr(psi_watchdog.signal, "signal", handlers.__setitem__)
    monkeypatch.setattr(psi_watchdog, "MemoryPressureWatchdog", lambda *args, **kwargs: host.guard)
    start = host.guard.start
    # The first sample may trip, so a stop must find its handler from then on.
    monkeypatch.setattr(host.guard, "start", lambda: signal.SIGTERM in handlers and start())
    before = running()
    stopper = threading.Timer(0.2, lambda: handlers[signal.SIGTERM]())
    stopper.start()

    assert psi_watchdog.main(["model"]) == 0

    stopper.join()
    assert _within(5, lambda: running() <= before)
    assert host.actions == [] and host.record() == NOTHING


# One kill path that fails


def _raise_at(monkeypatch, host, step, error):
    """Lets one step of the kill raise where it leaves the watchdog, and notes each attempt."""

    def broken(*args, **kwargs):
        host.actions.append((step, None, host.record()))
        raise error("stand-in")

    if step == "read":
        monkeypatch.setattr(host.guard, "_read_cgroup_pids", broken)
    elif step == "signal":
        kill = os.kill
        monkeypatch.setattr(
            psi_watchdog.os,
            "kill",
            lambda pid, sig: broken() if pid in TARGET_PIDS else kill(pid, sig),
        )
    elif step == "request":
        _answer_from_socket(monkeypatch, host, SimpleNamespace(AF_UNIX=1, SOCK_STREAM=1), broken)
    else:
        popen = psi_watchdog.subprocess.Popen
        monkeypatch.setattr(
            psi_watchdog.subprocess,
            "Popen",
            lambda argv, **kw: broken() if argv[:2] == ["docker", step] else popen(argv, **kw),
        )


def _answer_from_socket(monkeypatch, host, module, connection):
    """The guard's own request code, on a socket module whose socket() is `connection`."""
    module.socket = connection
    monkeypatch.delenv("DOCKER_HOST", raising=False)
    monkeypatch.setattr(psi_watchdog, "socket", module)
    monkeypatch.setattr(
        host.guard, "_docker_api", MemoryPressureWatchdog._docker_api.__get__(host.guard)
    )


ANY_ERROR = [MemoryError, RuntimeError, PermissionError, OSError]


@pytest.mark.parametrize("error", ANY_ERROR)
@pytest.mark.parametrize(
    ("step", "killer"),
    [
        *itertools.product(["read", "signal"], ["api kill", "kill", None]),
        ("request", "kill"),
        ("request", None),
        ("kill", "api kill"),
        ("kill", None),
    ],
)
def test_an_error_in_one_kill_path_leaves_the_others_their_turn(
    monkeypatch, host, step, error, killer
):
    paths = {
        "read": ["read", "api kill", "kill"],
        # A process that is gone is no reason to leave out the next one.
        "signal": ["signal"] * (2 if error is OSError else 1) + ["api kill", "kill"],
        "request": ["request", "kill"],
        "kill": ["api kill", "kill"],
    }[step]
    if step in ("request", "kill"):
        host.guard._direct_kill_ok = False
    host.answers["api kill"] = killer == "api kill"
    host.status = 0 if killer == "kill" else 1
    _raise_at(monkeypatch, host, step, error)
    host.trip()
    host.guard._thread.join(timeout=10)

    expected = paths[: paths.index(killer) + 1] if killer else paths
    if killer is None and step == "request" and not issubclass(error, OSError):
        expected = [*expected, "inspect"]  # The request may have gone out: ask, as without a reply.
    assert host.did() == expected
    assert host.guard.killed is bool(killer)
    assert host.record() == ONCE
    assert len(host.outcomes) == bool(killer)
    assert host.out.getvalue().count("no path to kill 'model' reported success") == (not killer)


@pytest.mark.parametrize("error", [MemoryError, RuntimeError, PermissionError])
def test_a_container_signalled_in_part_is_not_killed(monkeypatch, host, error):
    host.status = 1
    kill = os.kill  # The host's stand-in.

    def second_fails(pid, sig):
        kill(pid, sig)
        if pid == TARGET_PIDS[1]:
            raise error("stand-in")

    monkeypatch.setattr(psi_watchdog.os, "kill", second_fails)
    host.trip()
    host.guard._thread.join(timeout=10)

    assert host.did() == ["signal", "signal", "api kill", "kill"]
    assert not host.guard.killed and host.record() == ONCE


@pytest.mark.parametrize("command", ["fails", "raises"])
@pytest.mark.parametrize("error", [MemoryError, RuntimeError])
def test_a_kill_whose_reply_was_lost_to_an_error_is_asked_about(monkeypatch, host, error, command):
    class Connection(contextlib.nullcontext):
        def settimeout(self, seconds):
            pass

        def connect(self, path):
            pass

        def sendall(self, data):
            host.actions.append(("sent", None, host.record()))

        def recv(self, size):
            raise error("stand-in")

    def connection(*args):
        made = Connection()
        made.enter_result = made
        return made

    host.guard._direct_kill_ok = False
    host.status = 1  # `docker kill` fails on a container that is already stopped.
    _answer_from_socket(monkeypatch, host, SimpleNamespace(AF_UNIX=1, SOCK_STREAM=1), connection)

    if command == "raises":
        _raise_at(monkeypatch, host, "kill", error)

    def inspect(argv, **kwargs):
        host.actions.append(("inspect", argv[-1], host.record()))
        return SimpleNamespace(returncode=0, stdout="false\n")

    monkeypatch.setattr(psi_watchdog.subprocess, "run", inspect)
    host.trip()
    host.guard._thread.join(timeout=10)

    assert host.did() == ["sent", "kill", "inspect"]
    assert host.guard.killed and host.record() == ONCE
    assert len(host.outcomes) == 1


@pytest.mark.parametrize("error", ANY_ERROR)
@pytest.mark.parametrize("step", ["api update", "update"])
def test_an_error_after_the_kill_does_not_undo_it(monkeypatch, host, step, error):
    if step == "update":
        _raise_at(monkeypatch, host, step, error)
    else:
        act = host._act

        def refused(what, target):
            act(what, target)
            if what == step:
                raise error("stand-in")

        monkeypatch.setattr(host, "_act", refused)
    host.trip()
    host.guard._thread.join(timeout=10)

    assert host.did() == ["signal", "signal", "api update", "update"]
    assert host.guard.killed and host.record() == ONCE
    assert len(host.outcomes) == 1


@pytest.mark.parametrize(
    ("host", "event", "did"),
    [
        ("direct", "_hold_over", ["signal", "signal", "api update", "update"]),
        ("direct", "_reports_due", ["signal", "signal", "api update", "update"]),
        ("fallback", "_hold_over", ["api kill", "kill"]),
    ],
    indirect=["host"],
)
def test_an_error_while_the_reports_are_let_out_costs_no_kill(monkeypatch, host, event, did):
    failed = _fail_once(monkeypatch, getattr(host.guard, event), "set")
    host.trip()
    host.guard._thread.join(timeout=10)

    assert failed
    assert host.did() == did
    assert host.guard.killed
    # Threads that nobody woke go on by themselves, once REPORT_HOLD_S is over.
    late = psi_watchdog.REPORT_HOLD_S + SOON_S
    assert _within(late, lambda: host.record() == ONCE and len(host.outcomes) == 1), host.record()


@pytest.mark.parametrize("host", ["fallback"], indirect=True)
def test_an_error_while_the_fallback_runs_does_not_abandon_it(monkeypatch, host):
    waits = []

    def wait(timeout):
        waits.append(timeout)
        if len(waits) == 1:
            raise MemoryError
        return 0

    popen = psi_watchdog.subprocess.Popen

    def launch(argv, **kwargs):
        child = popen(argv, **kwargs)
        return SimpleNamespace(wait=wait) if argv[0] == "docker" else child

    monkeypatch.setattr(psi_watchdog.subprocess, "Popen", launch)
    host.trip()
    host.guard._thread.join(timeout=10)

    assert len(waits) == 2  # The second ends with the child, or at the command's deadline.
    assert host.did() == ["api kill", "kill"]
    assert host.guard.killed and host.record() == ONCE


# Kill, then reports, then outcome


@pytest.mark.parametrize(
    ("host", "kill"),
    [
        ("direct", ["signal", "signal"]),
        ("socket", ["api kill"]),
        ("fallback", ["api kill", "kill"]),
    ],
    indirect=["host"],
)
def test_nothing_is_reported_before_the_kill_is_out(host, kill):
    host.trip()
    host.guard._thread.join(timeout=10)

    assert host.did()[: len(kill)] == kill
    assert [record for _, _, record in host.actions[: len(kill)]] == [NOTHING] * len(kill)
    assert host.record() == ONCE
    assert len(host.outcomes) == 1


@pytest.mark.parametrize("step", ["api update", "update"])
def test_the_record_does_not_wait_for_the_restart_policy(host, step):
    updating = host.hang(step)
    host.trip()
    assert updating.wait(SOON_S)

    assert host.did()[:2] == ["signal", "signal"]
    assert _within(SOON_S, lambda: host.record() == ONCE), host.record()
    assert host.outcomes == []

    host.end()
    assert len(host.outcomes) == 1
    assert host.record() == ONCE


def test_report_threads_that_fit_only_after_the_kill_do_not_wait_for_the_update(monkeypatch, host):
    left = [3]

    def refuse(thread):
        left[0] -= thread.name == "psi-report"
        return thread.name == "psi-report" and left[0] >= 0 and not host.actions

    _limit_threads(monkeypatch, refuse)
    updating = host.hang("update")
    host.trip()
    assert updating.wait(SOON_S)
    assert _within(SOON_S, lambda: host.record() == ONCE), host.record()


@pytest.mark.parametrize("host", ["fallback"], indirect=True)
def test_an_unanswered_request_holds_every_report(host):
    asked = host.hang("api kill")
    host.trip()
    assert asked.wait(SOON_S)
    time.sleep(0.3)
    assert host.record() == NOTHING

    host.end()
    assert host.did() == ["api kill", "kill"]
    assert host.actions[1][2] == NOTHING
    assert host.record() == ONCE


@pytest.mark.parametrize("room", [True, False], ids=["threads", "no threads"])
@pytest.mark.parametrize("host", ["fallback"], indirect=True)
def test_a_hanging_fallback_holds_the_record_for_a_moment_only(monkeypatch, host, room):
    monkeypatch.setattr(psi_watchdog, "REPORT_HOLD_S", 1.0)
    if not room:
        _limit_threads(monkeypatch, lambda thread: thread.name == "psi-report")
    killing = host.hang("kill")
    host.trip()
    assert killing.wait(SOON_S)
    time.sleep(0.3)
    assert host.record() == NOTHING

    beside = ONCE if room else FILE_ONLY
    assert _within(SOON_S, lambda: host.record() == beside), host.record()
    assert host.outcomes == []
    host.end()
    assert host.record() == ONCE
    assert len(host.outcomes) == 1


@pytest.mark.parametrize(
    "refuse_at_start",
    [
        pytest.param(False, id="room"),
        pytest.param(True, id="room by the trip"),
    ],
)
@pytest.mark.parametrize("host", ["fallback"], indirect=True)
def test_a_hanging_fallback_leaves_the_record_when_threads_fit_again(
    monkeypatch, host, refuse_at_start
):
    started, refused = threading.Event(), []

    def refuse(thread):
        if thread.name != "psi-report" or started.is_set() or not refuse_at_start:
            return False
        refused.append(thread)
        return True

    _limit_threads(monkeypatch, refuse)
    killing = host.hang("kill")
    host.start()
    started.set()  # Every thread can start from here, before the trip.
    host.pressure.set()
    assert killing.wait(SOON_S)
    assert host.actions[-1][2] == NOTHING
    assert bool(refused) == refuse_at_start

    in_time = _within(psi_watchdog.REPORT_HOLD_S + 2, lambda: host.record() == ONCE)
    host.guard.stop()
    assert in_time and host.record() == ONCE, host.record()


@pytest.mark.parametrize("host", ["fallback"], indirect=True)
def test_a_fallback_that_hangs_as_it_starts_does_not_hold_the_record(monkeypatch, host):
    # Starting `docker` reads a large program from disk, which a stalled host may never finish.
    monkeypatch.setattr(psi_watchdog, "REPORT_HOLD_S", 0.2)
    popen, starting = host._popen, threading.Event()

    def hang(argv, **kwargs):
        if argv[0] == "docker":
            starting.set()
            host.release.wait(30)
        return popen(argv, **kwargs)

    monkeypatch.setattr(psi_watchdog.subprocess, "Popen", hang)
    host.trip()
    assert starting.wait(SOON_S)
    assert _within(SOON_S, lambda: host.record() == ONCE), host.record()


@pytest.mark.parametrize("host", ["fallback"], indirect=True)
def test_room_for_threads_is_used_as_soon_as_the_fallback_runs(monkeypatch, host):
    # Room only for a moment then; with a thread each, a blocked inbox costs no other report.
    monkeypatch.setattr(psi_watchdog, "REPORT_HOLD_S", 1.0)
    _stall(monkeypatch, host, "inbox launch")
    killing, full_again = host.hang("kill"), threading.Event()
    _limit_threads(
        monkeypatch,
        lambda thread: (
            thread.name == "psi-report" and (full_again.is_set() or not killing.is_set())
        ),
    )
    host.trip()
    assert killing.wait(SOON_S)
    time.sleep(0.3)
    full_again.set()
    assert _within(SOON_S, lambda: host.record() == {**ONCE, "inbox": 0}), host.record()


@pytest.mark.parametrize("host", ["direct", "fallback"], indirect=True)
def test_a_retried_report_thread_that_hangs_as_it_starts_holds_up_no_kill(monkeypatch, host):
    # Making a thread takes memory for its stack, which a stalled host may never find. Before
    # the first sample that would hold the sampler itself; from the trip on it holds up no kill.
    start = UnwaitedThread.start
    starting = threading.Event()

    def hang(thread):
        if thread.name != "psi-report":
            return start(thread)
        if not host.actions:
            raise RuntimeError("can't start new thread")
        starting.set()
        host.release.wait(30)
        raise RuntimeError("can't start new thread")

    monkeypatch.setattr(UnwaitedThread, "start", hang)
    host.trip()
    assert starting.wait(SOON_S)
    assert host.did() == (["signal"] * 2 if host.guard._direct_kill_ok else ["api kill", "kill"])


@linux_only
@pytest.mark.parametrize(
    "stalled",
    [
        pytest.param(False, id="writable"),
        pytest.param(True, id="fifo nobody reads"),
    ],
)
@pytest.mark.parametrize("host", ["socket"], indirect=True)
def test_a_blocked_file_without_report_threads_costs_only_the_file(monkeypatch, host, stalled):
    _limit_threads(monkeypatch, lambda thread: thread.name == "psi-report")
    if stalled:
        host.log.parent.mkdir(parents=True)
        os.mkfifo(host.log)
    expected = {**ONCE, "file": int(not stalled)}
    host.trip()
    assert _within(SOON_S, lambda: host.guard.killed)

    in_time = _within(6, lambda: host.record() == expected)
    if stalled:  # Lets a writer that waits go on, so the test ends.
        os.close(os.open(host.log, os.O_RDONLY | os.O_NONBLOCK))
    assert in_time, "journal or inbox missing before the file was read"


@pytest.mark.parametrize("stalled", ["journal", "file", "inbox"])
def test_a_stalled_destination_costs_only_its_own_report(monkeypatch, host, stalled):
    # During the silent update, and at a stop then.
    monkeypatch.setattr(psi_watchdog, "STOP_WAIT_S", 0.5)
    updating = host.hang("update")
    monkeypatch.setitem(host.guard._unclaimed, stalled, lambda line: host.release.wait(30))
    host.trip()
    assert updating.wait(SOON_S)

    others = {**ONCE, stalled: 0}
    assert _within(SOON_S, lambda: host.record() == others), host.record()
    began = time.monotonic()
    host.guard.stop()
    assert time.monotonic() - began < SOON_S


# The container that is named


def test_a_fallback_after_a_lost_reply_spares_a_new_container_with_the_name(monkeypatch):
    # The request stopped the guarded container and only the answer was lost; it is still there
    # under its ID, and another container has the name.
    running = {"original-id": True, "new-id": True}
    guard = MemoryPressureWatchdog("model")
    guard._container_id = "original-id"

    class Socket:
        def __enter__(self):
            return self

        def __exit__(self, *exc):
            pass

        def settimeout(self, seconds):
            pass

        def connect(self, path):
            pass

        def sendall(self, request):
            assert b"/containers/original-id/kill?" in request
            running["original-id"] = False

        def recv(self, size):
            raise TimeoutError

    def docker(argv, **kwargs):
        addressed = "new-id" if argv[-1] == "model" else argv[-1]
        if "inspect" in argv:
            return SimpleNamespace(returncode=0, stdout=str(running[addressed]).lower())
        was_running, running[addressed] = running[addressed], False
        status = int(not was_running)
        return SimpleNamespace(returncode=status, wait=lambda timeout: status)

    monkeypatch.setenv("DOCKER_HOST", "unix:///stand-in")
    monkeypatch.setattr(
        psi_watchdog,
        "socket",
        SimpleNamespace(AF_UNIX=1, SOCK_STREAM=1, socket=lambda *args: Socket()),
    )
    monkeypatch.setattr(psi_watchdog.subprocess, "run", docker)
    monkeypatch.setattr(psi_watchdog.subprocess, "Popen", docker)

    assert guard._kill()
    assert running == {"original-id": False, "new-id": True}


@pytest.mark.parametrize("resolved", ["original-id", None], ids=["id", "no id"])
@pytest.mark.parametrize("room", [True, False], ids=["threads", "no threads"])
@pytest.mark.parametrize("host", ["direct", "fallback"], indirect=True)
def test_every_call_names_the_id_and_without_one_there_is_none(monkeypatch, host, room, resolved):
    host.guard._container_id = resolved
    host.answers["api kill"] = None  # Sent, no answer: the last step asks whether it stopped.
    host.status = 1
    if not room:
        _limit_threads(monkeypatch, lambda thread: thread.name == "psi-report")
    host.trip()
    if resolved is None:  # Docker looks a name up anew each time: it is no target (#3999).
        assert _within(SOON_S, lambda: "nothing was stopped" in host.out.getvalue())
        time.sleep(0.2)  # As many readings more.
        assert host.actions == [] and not host.guard.tripped and host.guard._thread.is_alive()
        return
    host.guard._thread.join(timeout=10)

    calls = [(what, named) for what, named, _ in host.actions if what != "signal"]
    if host.guard._direct_kill_ok:
        assert calls == [("api update", resolved), ("update", resolved)]
    else:
        assert calls == [("api kill", resolved), ("kill", resolved), ("inspect", resolved)]
        assert f"docker kill {resolved}\n" in host.out.getvalue()


def test_a_resolved_id_is_kept_while_its_cgroup_is_not_found(monkeypatch, tmp_path):
    # The name moves to a new container in between; the guard stays with the one it resolved.
    original, new = "9a" * 32, "b7" * 32
    owner, asked = [original], []

    def docker(argv, **kwargs):
        asked.append(argv)
        return SimpleNamespace(returncode=0, stdout=owner[0] + "\n")

    monkeypatch.setattr(psi_watchdog, "CGROUP_PROCS_CANDIDATES", (str(tmp_path / "{id}"),))
    monkeypatch.setattr(psi_watchdog.subprocess, "run", docker)
    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: (0.0, 0.0))
    write_record(original, "model")
    guard = MemoryPressureWatchdog("model")
    guard._sample(None)
    guard._resolver.join(5)
    owner[0] = new
    guard._sample(None)
    assert guard._container_id == original and guard._cgroup_procs is None

    (tmp_path / original).write_text("")
    guard._sample(None)
    assert guard._cgroup_procs == str(tmp_path / original)
    assert len(asked) == 1


class LateDocker(BaseHTTPRequestHandler):
    """dockerd between a container's kill and its own notice of the end: every update fails (#2372)."""

    def do_POST(self):
        self.rfile.read(int(self.headers["content-length"]))
        self.server.asked.append((self.path, time.monotonic()))
        noticed = time.monotonic() >= self.server.notices_at
        self.server.policy = "no" if noticed else self.server.policy
        self.send_response(200 if noticed else 500)
        self.end_headers()

    def address_string(self):
        return "docker"

    def log_message(self, *args):
        pass


@linux_only
def test_the_restart_policy_is_off_once_docker_has_seen_the_container_end(monkeypatch, tmp_path):
    """Tracker #2372: Docker answers 500 until then, over the socket and to its command alike."""
    command = tmp_path / "docker"
    command.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
    command.chmod(0o755)
    monkeypatch.setenv("PATH", f"{tmp_path}:{os.environ['PATH']}")
    victim = subprocess.Popen(["sleep", "60"])
    listed = tmp_path / "cgroup.procs"
    listed.write_text(f"{victim.pid}\n", encoding="utf-8")
    guard = MemoryPressureWatchdog("model")
    guard._container_id, guard._cgroup_procs = "original-id", str(listed)
    guard._direct_kill_ok = True
    # A socket's path has room for 107 characters, which the test's own folder may exceed.
    with (
        tempfile.TemporaryDirectory() as folder,
        socketserver.UnixStreamServer(f"{folder}/docker.sock", LateDocker) as docker,
    ):
        docker.asked, docker.policy = [], "unless-stopped"
        docker.notices_at = time.monotonic() + 1.04
        threading.Thread(target=docker.serve_forever, daemon=True).start()
        monkeypatch.setenv("DOCKER_HOST", f"unix://{folder}/docker.sock")
        try:
            assert guard._kill()
        finally:
            docker.shutdown()
            victim.kill()
            victim.wait()
    assert docker.policy == "no", docker.asked
    assert {path for path, _ in docker.asked} == {"/containers/original-id/update"}


def test_a_docker_that_never_takes_the_restart_policy_does_not_hold_the_guard(monkeypatch, host):
    host.status = 1
    monkeypatch.setattr(psi_watchdog, "RESTART_POLICY_PAUSES_S", (0.01, 0.01))
    host.trip()
    host.guard._thread.join(timeout=10)

    assert host.did() == ["signal", "signal", *["api update", "update"] * 3]
    assert host.guard.killed and host.record() == ONCE
    assert len(host.outcomes) == 1


def test_a_docker_that_hangs_is_not_asked_about_the_restart_policy_again(monkeypatch, host):
    host.status = 1
    monkeypatch.setattr(psi_watchdog, "RESTART_POLICY_PAUSES_S", (0.01, 0.01))
    monkeypatch.setattr(psi_watchdog, "RESTART_POLICY_LIMIT_S", 0.0)
    host.trip()
    host.guard._thread.join(timeout=10)

    assert host.did() == ["signal", "signal", "api update", "update"]
    assert host.guard.killed and host.record() == ONCE


# Stop during a trip


def test_a_stop_during_the_restart_policy_update_returns_with_the_record(host):
    updating = host.hang("update")
    host.trip()
    assert updating.wait(SOON_S)

    began = time.monotonic()
    host.guard.stop()
    assert time.monotonic() - began < SOON_S  # Not the 30 s of the update.
    assert host.record() == ONCE
    assert host.outcomes == []


@pytest.mark.parametrize("host", ["fallback"], indirect=True)
def test_a_stop_during_an_unanswered_request_waits_for_the_fallback(host):
    asked = host.hang("api kill")
    host.trip()
    assert asked.wait(SOON_S)
    threading.Timer(0.5, host.release.set).start()

    host.guard.stop()

    assert host.did() == ["api kill", "kill"]
    assert host.record() == ONCE


# Every state from the kill on, with every shortage of threads, stalled destination and stop


# When a report thread can start.
ROOM = ("always", "by the trip", "after a kill action", "for two", "for one", "never")
# Where the trip is held: (route, the calls that stay silent, the calls until the stop).
STAGES = {
    "answered": ("socket", (), ["api kill"]),
    "policy request": ("direct", ("api update",), ["signal", "signal", "api update"]),
    "policy command": ("direct", ("update",), ["signal", "signal", "api update", "update"]),
    "request": ("fallback", ("api kill",), ["api kill"]),
    "fallback": ("fallback", ("kill",), ["api kill", "kill"]),
    "question": ("fallback", ("inspect",), ["api kill", "kill", "inspect"]),
    "policy launch": ("direct", ("update launch",), ["signal", "signal", "api update", "update"]),
    "fallback launch": ("fallback", ("kill launch",), ["api kill", "kill"]),
    "question launch": ("fallback", ("inspect launch",), ["api kill", "kill", "inspect"]),
}
LATER_CALLS = ("api update", "update", "inspect")
# The stages held by a command that runs until its deadline; the others end soon by themselves.
UNTIL_DEADLINE = ("policy command", "fallback")
# The stages held for as long as the host does not start a command.
LAUNCHES = ("policy launch", "fallback launch", "question launch")
# What each stalled destination costs. An inbox command that hangs was still handed the line.
STALLS = {
    "nothing": ONCE,
    "journal": {**ONCE, "journal": 0},
    "file": {**ONCE, "file": 0},  # Refused at once.
    "slow file": {**ONCE, "file": 0},  # The disk does not answer.
    "inbox": ONCE,
    "inbox launch": {**ONCE, "inbox": 0},
}
# The reports without a thread, which follow when every command is over.
AFTER_THE_COMMANDS = {
    "for two": ("inbox",),
    "for one": ("inbox", "journal"),
    "never": ("inbox", "journal"),
}
# No thread before the last command runs, so none while that command cannot even start.
NO_THREAD_YET = ("by the trip", "after a kill action", "never")


def _expected(room, stage, stalled):
    """The record while a command hangs, and once every command is over."""
    later = AFTER_THE_COMMANDS.get(room, ())
    after = STALLS[stalled]
    beside = {**after, **dict.fromkeys(later, 0)}
    if stalled == "inbox launch" and "journal" in later:
        after = FILE_ONLY  # Starting a process has no time limit, and the journal comes after it.
    if (room, stalled) == ("never", "slow file"):
        beside = after = NOTHING  # The disk holds the sampler itself.
    if stage == "fallback launch" and room in NO_THREAD_YET:
        beside = NOTHING
    return beside, beside if stage in LAUNCHES else after


def _stall(monkeypatch, host, stalled):
    if stalled == "journal":

        class FullPipe(io.StringIO):
            def write(self, text):
                host.release.wait(30)
                return super().write(text)

        host.out = FullPipe()
        monkeypatch.setattr(psi_watchdog, "sys", SimpleNamespace(stdout=host.out))
    elif stalled == "file":
        host.log.parent.mkdir(parents=True)
        os.mkfifo(host.log)
    elif stalled == "slow file":
        write = os.write

        def slow(descriptor, data):
            if TRIP.encode() in data:
                host.release.wait(30)
            return write(descriptor, data)

        monkeypatch.setattr(psi_watchdog.os, "write", slow)
    elif stalled.startswith("inbox"):

        def inbox(argv, **kwargs):
            if stalled == "inbox launch":
                host.release.wait(30)

            host.notices.append(argv)
            host.children.append(Child(argv, host.release))
            return host.children[-1]

        monkeypatch.setattr(host, "_inbox", inbox)


def _limit_room(monkeypatch, host, room):
    """Refuses report threads as `room` says; the caller sets the event after host.start()."""
    started, fit = threading.Event(), []

    def refuse(thread):
        if thread.name != "psi-report":
            return False
        if room in ("for one", "for two"):
            fit.append(thread)
            return len(fit) > (1 if room == "for one" else 2)
        room_now = {
            "always": True,
            "by the trip": started.is_set(),
            "after a kill action": bool(host.actions),
            "never": False,
        }
        return not room_now[room]

    _limit_threads(monkeypatch, refuse)
    return started


def _set_the_stage(monkeypatch, host, stage):
    """Holds the trip where `stage` says, with every limit to scale."""
    for limit, seconds in (
        ("REPORT_HOLD_S", 0.2),
        ("INBOX_TIMEOUT_S", 0.2),
        ("STOP_WAIT_S", 1.0),
        ("DOCKER_CLI_LIMIT_S", 2.5),
        ("RESTART_POLICY_PAUSES_S", (0.05, 0.1)),
        ("RESTART_POLICY_LIMIT_S", 0.5),
    ):
        monkeypatch.setattr(psi_watchdog, limit, seconds)
    for call in STAGES[stage][1]:
        host.hang(call)
    if stage in ("request", "question", "question launch"):
        host.answers["api kill"] = None
    if stage in ("question", "question launch"):
        host.status = 1

    def bounded(what, target):  # A silent request or question ends by itself.
        host.actions.append((what, target, host.record()))
        if what in host.hangs:
            host.release.wait(30 if what in ("kill", "update") else 0.2)

    monkeypatch.setattr(host, "_act", bounded)


def _time_the_holds_from_their_events(monkeypatch, host, route, expected):
    """Makes the two scaled limits wait for what they stand for, so that load costs no record.

    A report's hold runs out only once the `docker kill` it goes beside has been called, and
    `stop()` starts its own limit only once the record is as `expected`. Both limits still run.

    Returns:
        list[float]: The limit of every wait that `stop()` asked for.
    """
    guard, asked = host.guard, []
    hold, settled = guard._hold_over.wait, guard._settled.wait

    def held(timeout):
        if route == "fallback":
            _within(SOON_S, lambda: "kill" in host.did() or guard._hold_over.is_set())
        return hold(timeout)

    def stopping(timeout):
        asked.append(timeout)
        _within(SOON_S, lambda: host.record() == expected())
        return settled(timeout)

    monkeypatch.setattr(guard._hold_over, "wait", held)
    monkeypatch.setattr(guard._settled, "wait", stopping)
    return asked


@linux_only
@pytest.mark.parametrize("late", ["the kill's launch", "the reports"])
def test_a_slow_machine_leaves_the_same_record(monkeypatch, tmp_path, late):
    """The cell that failed once under load, with a loaded machine's delays put in (#3723)."""
    popen, send = Host._popen, MemoryPressureWatchdog._send

    def late_launch(host, argv, **kwargs):
        if argv[:2] == ["docker", "kill"]:
            time.sleep(2 * psi_watchdog.REPORT_HOLD_S)
        return popen(host, argv, **kwargs)

    def late_report(guard, name):
        if current_name() == "psi-report":
            time.sleep(1.5 * psi_watchdog.STOP_WAIT_S)
        send(guard, name)

    if late == "the reports":
        monkeypatch.setattr(MemoryPressureWatchdog, "_send", late_report)
    else:
        monkeypatch.setattr(Host, "_popen", late_launch)
    test_every_pair_of_states_leaves_its_record(
        monkeypatch, tmp_path, "for two", "fallback launch", "inbox launch", True
    )


@linux_only
@pytest.mark.parametrize("stop", [False, True], ids=["", "stop"])
@pytest.mark.parametrize("stalled", STALLS)
@pytest.mark.parametrize("stage", STAGES)
@pytest.mark.parametrize("room", ROOM)
def test_every_pair_of_states_leaves_its_record(monkeypatch, tmp_path, room, stage, stalled, stop):
    route, _, calls = STAGES[stage]
    host = Host(monkeypatch, tmp_path, route)
    beside, after = _expected(room, stage, stalled)
    # Without a thread, a disk that does not answer holds the sampler before its next step.
    held = (room, stalled) == ("never", "slow file")
    if held:
        calls = [call for call in calls if call not in LATER_CALLS]
    # The promise: with a thread for it, a writable file has the trip in every cell.
    if room not in NO_THREAD_YET:
        assert beside["file"] == after["file"] == int("file" not in stalled)
    _set_the_stage(monkeypatch, host, stage)
    _stall(monkeypatch, host, stalled)
    started = _limit_room(monkeypatch, host, room)
    asked = _time_the_holds_from_their_events(monkeypatch, host, route, lambda: now)
    try:
        host.start()
        started.set()
        host.pressure.set()
        assert _within(SOON_S, lambda: host.did()[: len(calls)] == calls), host.did()
        now = beside if stage in UNTIL_DEADLINE else after
        if now == NOTHING:
            time.sleep(2 * psi_watchdog.REPORT_HOLD_S)  # Long enough for a report to come.
        if stop:
            began = time.monotonic()
            host.guard.stop()
            assert time.monotonic() - began < SOON_S
            assert set(asked) <= {psi_watchdog.STOP_WAIT_S}
        else:
            assert _within(SOON_S, lambda: host.record() == now), host.record()
        assert host.record() == now
        if stage in UNTIL_DEADLINE:
            assert not any(child.killed for child in host.children if child.argv[0] == "docker")
        # The destination is still stalled: every child is gone, and the rest has followed.
        assert _within(SOON_S + 1, lambda: host.record() == after), host.record()
        assert held or _within(SOON_S, lambda: all(child.reaped for child in host.children))
        commands = ("fallback",) if held else UNTIL_DEADLINE  # The update comes after the file.
        told = stalled == "inbox" and after["inbox"]
        assert len(host.children) == (stage in commands) + told
    finally:
        host.end()

    kills = [record for what, _, record in host.actions if what in ("signal", "api kill", "kill")]
    assert kills == [NOTHING] * len(kills)
    assert {target for what, target, _ in host.actions if what != "signal"} == {"original-id"}
    if room == "never":  # The file is out before a call that only follows the kill.
        later = [record for what, _, record in host.actions if what in LATER_CALLS]
        assert later == [{**NOTHING, "file": int(stalled != "file")}] * len(later)
    # Once the destination answers again, nothing is missing and nothing went out twice.
    in_the_end = {**ONCE, "file": int(stalled != "file")}
    assert _within(SOON_S, lambda: host.record() == in_the_end), host.record()


COMMAND_SCRIPT = """#!/bin/sh
case " $* " in *" $HANGS "*) ;; *) exit 1 ;; esac
echo $$ > "$HOME/child.new" && mv "$HOME/child.new" "$HOME/child"
exec sleep 60
"""


@linux_only
@pytest.mark.parametrize("stalled", ["journal", "inbox launch", "slow file"])
@pytest.mark.parametrize("room", ["always", "for two", "for one", "never"])
@pytest.mark.parametrize("command", ["update", "kill", "inspect", "add"])
def test_a_child_is_gone_at_its_deadline_while_a_report_is_blocked(
    monkeypatch, tmp_path, command, room, stalled
):
    # Real children of a stand-in program for both commands ("add" is the inbox's); the stalled
    # destination answers only in the teardown.
    if (command, stalled) == ("add", "inbox launch"):
        pytest.skip("no inbox child exists then")
    if (room, stalled) == ("never", "slow file"):
        pytest.skip("without a thread the disk holds the sampler; the table says so")
    popen, run = subprocess.Popen, subprocess.run
    host = Host(monkeypatch, tmp_path, "direct" if command == "update" else "fallback")
    host.answers["api kill"] = None
    _stall(monkeypatch, host, stalled)
    stand_in = tmp_path / "stand-in"
    stand_in.write_text(COMMAND_SCRIPT)
    stand_in.chmod(0o755)
    monkeypatch.setenv("HANGS", command)
    children = []

    def launch(argv, **kwargs):
        if argv[0] == "coord-inbox" and stalled == "inbox launch":
            return host._inbox(argv)
        children.append(popen([str(stand_in), *argv[1:]], **kwargs))
        return children[-1]

    monkeypatch.setattr(psi_watchdog.subprocess, "Popen", launch)
    monkeypatch.setattr(
        psi_watchdog.subprocess, "run", lambda argv, **kw: run([str(stand_in), *argv[1:]], **kw)
    )
    for limit, seconds in (
        ("REPORT_HOLD_S", 0.2),
        ("INBOX_TIMEOUT_S", 0.5),
        ("DOCKER_CLI_LIMIT_S", 1.0),
        ("DOCKER_INSPECT_TIMEOUT_S", 0.5),
    ):
        monkeypatch.setattr(psi_watchdog, limit, seconds)
    _limit_room(monkeypatch, host, room).set()
    try:
        host.trip()
        assert _within(SOON_S + 2, (tmp_path / "child").exists)
        child = Path("/proc") / (tmp_path / "child").read_text().strip()
        # A child that is killed but not reaped keeps its entry.
        assert _within(SOON_S, lambda: not child.exists()), (child / "stat").read_text()
        lost = {"inbox launch": "inbox", "slow file": "file"}.get(stalled, stalled)
        written = int(lost != "file")
        assert _within(SOON_S, lambda: host.record()["file"] == written), host.record()
        assert host.record()[lost] == 0
    finally:
        host.end()
        for process in children:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=10)


@linux_only
@pytest.mark.parametrize("held", [False, True], ids=["responsive", "held"])
@pytest.mark.parametrize("room", [0, 1, 2, 3], ids=["none", "one", "two", "all"])
def test_a_writable_file_has_the_trip_while_the_inbox_command_cannot_start(
    monkeypatch, tmp_path, room, held
):
    # A write lease on the command makes the kernel hold the exec until the lease is given back.
    import fcntl

    launch = subprocess.Popen
    host = Host(monkeypatch, tmp_path, "socket")
    monkeypatch.setattr(psi_watchdog.subprocess, "Popen", launch)
    inbox, received = tmp_path / "coord-inbox", tmp_path / "received"
    inbox.write_text('#!/bin/sh\necho delivered >> "$HOME/received"\n')
    inbox.chmod(0o755)
    monkeypatch.setattr(psi_watchdog, "which", lambda command: str(tmp_path / command))
    started, opened = [], threading.Event()

    def refuse(thread):
        if thread.name == "psi-report":
            started.append(thread)
        return thread.name == "psi-report" and len(started) > room

    _limit_threads(monkeypatch, refuse)
    previous = signal.signal(signal.SIGIO, lambda *_: opened.set())
    lease = os.open(inbox, os.O_RDONLY)
    try:
        if held:
            fcntl.fcntl(lease, fcntl.F_SETLEASE, fcntl.F_WRLCK)
        host.trip()
        assert _within(SOON_S, opened.is_set if held else received.exists)
        assert host.did() == ["api kill"]
        assert _within(SOON_S, lambda: host.record()["file"] == 1), host.record()
        assert received.exists() != held
    finally:
        if held:
            fcntl.fcntl(lease, fcntl.F_SETLEASE, fcntl.F_UNLCK)
        os.close(lease)
        host.end()
        signal.signal(signal.SIGIO, previous)
    assert host.record() == {**ONCE, "inbox": 0}  # The real command took the notice.
    assert received.read_text() == "delivered\n"


def test_every_stop_limit_leaves_room_for_the_one_inside_it():
    # The guard's own waits, then systemd's limit for the unit, then the caller's for `systemctl
    # stop`. The room is for what no wait covers: signals, scheduling, and the end of the process.
    room_s = 5.0
    needed = (
        psi_watchdog.DOCKER_REQUEST_LIMIT_S
        + psi_watchdog.REPORT_HOLD_S
        + psi_watchdog.INBOX_TIMEOUT_S
    )
    allowed = 2 * psi_watchdog.PSI_SAMPLE_INTERVAL_S + psi_watchdog.STOP_WAIT_S
    assert needed < allowed
    assert allowed + room_s <= psi_guard_unit.UNIT_STOP_LIMIT_S
    assert psi_guard_unit.UNIT_STOP_LIMIT_S + room_s <= psi_guard_unit.STOP_CALL_LIMIT_S


GUARD_PROCESS = """
import sys
from pathlib import Path
from dreamference.vllm_server import psi_watchdog

home = Path(sys.argv[1])
psi_watchdog.CGROUP_PROCS_CANDIDATES = (str(home / "{id}.procs"),)
find, found = psi_watchdog.MemoryPressureWatchdog._find_cgroup, []

def finds(guard, container_id):
    find(guard, container_id)
    found.append(container_id)

def pressure():
    return (0.0, 27.0) if found else (0.0, 0.0)

psi_watchdog.MemoryPressureWatchdog._find_cgroup = finds

psi_watchdog.read_memory_pressure_full = pressure
raise SystemExit(psi_watchdog.main(["model"]))
"""


@linux_only
@pytest.mark.parametrize(
    ("at", "stalled"),
    [
        ("signals", None),
        ("update", None),
        ("update", "file"),
        ("request", None),
        ("fallback", None),
    ],
)
def test_the_guard_process_stopped_during_a_trip_leaves_kill_and_record(tmp_path, at, stalled):
    # The unit's own process with a real SIGTERM. dockerd accepts and never answers, `docker
    # update` and `docker kill` hang; the guarded "container" is one process of this test.
    original = "9a" * 32
    asked, noticed = tmp_path / "docker.log", tmp_path / "inbox.log"
    log = tmp_path / ".local/state/ragon/psi-trips.log"
    write_record(original, "model", tmp_path)
    if stalled == "file":
        os.mkfifo(log)
    tools = tmp_path / "bin"
    tools.mkdir()
    scripts = {
        "docker": f'echo "$@" >> "{asked}"\n[ "$1" = inspect ] && echo {original} && exit 0\n'
        "exec sleep 60\n",
        "coord-inbox": f'echo "$@" >> "{noticed}"\n',
    }
    for name, body in scripts.items():
        (tools / name).write_text("#!/bin/sh\n" + body)
        (tools / name).chmod(0o755)
    direct = at in ("signals", "update")

    def said(path, words):
        return path.exists() and words in path.read_text()

    with (
        tempfile.TemporaryDirectory() as short,
        socket.socket(socket.AF_UNIX) as mute,
        (tmp_path / "out").open("wb") as out,
        subprocess.Popen(["sleep", "60"]) as container,
    ):
        mute.bind(f"{short}/docker.sock")
        mute.listen(8)
        mute.settimeout(20)
        if direct:
            (tmp_path / f"{original}.procs").write_text(f"{container.pid}\n")
        guard = subprocess.Popen(
            [sys.executable, "-u", "-c", GUARD_PROCESS, str(tmp_path)],
            stdin=subprocess.DEVNULL,
            stdout=out,
            start_new_session=True,
            env={
                "HOME": str(tmp_path),
                "PATH": f"{tools}:/usr/bin:/bin",
                "DOCKER_HOST": f"unix://{short}/docker.sock",
            },
            cwd=Path(__file__).parents[1],
        )
        try:
            if at == "signals":
                assert container.wait(timeout=20) == -signal.SIGKILL
            elif at == "request":
                mute.accept()
            else:
                step = "update --restart=no" if at == "update" else "kill"
                step = f"{step} {original}"
                assert _within(25, lambda: said(asked, step))
            began = time.monotonic()
            guard.terminate()
            assert guard.wait(timeout=30) == 1
            took = time.monotonic() - began
        finally:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(guard.pid, signal.SIGKILL)
            guard.wait(timeout=10)
            container.kill()

    assert took < STOP_LIMIT_S
    if direct:
        assert container.returncode == -signal.SIGKILL
    else:
        assert said(asked, f"kill {original}")
    question = "inspect --type=container --format {{.Id}} model"
    assert "model" not in asked.read_text().replace(question, "")
    assert (tmp_path / "out").read_text().count(TRIP) == 1
    assert said(noticed, TRIP)
    if stalled != "file":
        assert log.read_text().count(TRIP) == 1


LAUNCH_PROCESS = """
import sys, threading
from pathlib import Path
from dreamference.vllm_server import psi_watchdog
from dreamference.vllm_server.unwaited_thread import UnwaitedThread

home, room, target = Path(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3])
start, started = UnwaitedThread.start, []
one, second = threading.Lock(), threading.Event()

def limited(thread):
    if thread.name != "psi-report":
        return start(thread)
    with one:
        if len(started) >= room:
            raise RuntimeError("can't start new thread")
        started.append(thread)
        number = len(started)
    start(thread)
    if target and number == 1:
        second.wait(0.5)  # Whoever else hands out threads does it now, before this one is noted.
    elif number == 2:
        second.set()

UnwaitedThread.start = limited
psi_watchdog.REPORT_HOLD_S, psi_watchdog.STOP_WAIT_S = 0.5, 2.0
psi_watchdog.read_memory_pressure_full = lambda: (0.0, 27.0 * (home / "trip").exists())
guard_class = psi_watchdog.MemoryPressureWatchdog
guard_class._resolve = lambda *_: None
guard_class._read_cgroup_pids = lambda guard: [target] if target else []
begin = guard_class.start

def bound(guard):  # As after a healthy minute.
    guard._container_id, guard._direct_kill_ok = "original-id", bool(target)
    return begin(guard)

guard_class.start = bound
raise SystemExit(psi_watchdog.main(["model"]))
"""


@linux_only
@pytest.mark.parametrize("first_sample", [False, True], ids=["later", "first sample"])
@pytest.mark.parametrize(
    ("room", "expected"),
    [(3, ONCE), (2, {**ONCE, "inbox": 0}), (1, FILE_ONLY)],
    ids=["three", "two", "one"],
)
def test_the_guard_process_stopped_while_docker_cannot_start_leaves_its_file(
    tmp_path, room, expected, first_sample
):
    # A write lease on the command makes the kernel hold the exec; the record is read after the
    # guard's exit and before the lease is given back. A trip on the first sample signals the
    # target itself, so that its report threads are due while start() may still be running.
    import fcntl

    docker, noticed, out = (tmp_path / name for name in ("docker", "inbox.log", "out"))
    for path, body in ((docker, "exit 0"), (tmp_path / "coord-inbox", f'echo "$@" >> "{noticed}"')):
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)
    log = tmp_path / ".local/state/ragon/psi-trips.log"
    opened = threading.Event()
    previous = signal.signal(signal.SIGIO, lambda *_: opened.set())
    lease = os.open(docker, os.O_RDONLY)
    try:
        fcntl.fcntl(lease, fcntl.F_SETLEASE, fcntl.F_WRLCK)
        if first_sample:
            (tmp_path / "trip").touch()
        with (
            out.open("wb") as stdout,
            subprocess.Popen(["sleep", "60"]) as target,
            subprocess.Popen(
                [
                    *(sys.executable, "-u", "-c", LAUNCH_PROCESS, str(tmp_path), str(room)),
                    str(target.pid if first_sample else 0),
                ],
                stdin=subprocess.DEVNULL,
                stdout=stdout,
                env={
                    "HOME": str(tmp_path),
                    "PATH": f"{tmp_path}:/usr/bin:/bin",
                    "DOCKER_HOST": f"unix://{tmp_path}/none",
                },
                cwd=Path(__file__).parents[1],
            ) as guard,
        ):
            try:
                (tmp_path / "trip").touch()
                assert _within(20, opened.is_set)
                time.sleep(1.0)  # Past an overlap, so that every thread is handed out.
                guard.terminate()
                assert guard.wait(timeout=20) == 1
                record = {
                    name: path.read_text().count(TRIP) if path.exists() else 0
                    for name, path in (("journal", out), ("file", log), ("inbox", noticed))
                }
            finally:
                guard.kill()
                target.kill()
    finally:
        fcntl.fcntl(lease, fcntl.F_SETLEASE, fcntl.F_UNLCK)
        os.close(lease)
        signal.signal(signal.SIGIO, previous)
    assert record == expected
