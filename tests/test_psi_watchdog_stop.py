"""Memory-pressure watchdog stop and trip behavior."""

import contextlib
import io
import json
import os
import runpy
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from types import SimpleNamespace

import pytest
from psi_threads import running, write_record

from dreamference.vllm_server import psi_watchdog, unwaited_thread
from dreamference.vllm_server.psi_watchdog import MemoryPressureWatchdog
from dreamference.vllm_server.unwaited_thread import UnwaitedThread

# From the trip to the first kill action when a report destination stalls.
REPORT_STALL_KILL_S = 2.0
# From the trip to the last kill action when, on top, the container service never answers. The
# box proof (tests/psi_watchdog_box.py) allows 12 s until the container is gone.
WORST_KILL_S = 6.0

linux_only = pytest.mark.skipif(sys.platform != "linux", reason="Linux pipes, FIFOs and /dev/full")


def test_a_watchdog_that_never_started_stops_without_a_thread_to_wait_for():
    watchdog = MemoryPressureWatchdog("dreamference-vllm-18001")

    watchdog.stop()

    assert watchdog._thread is None
    assert watchdog._stop.is_set()


def test_the_trip_line_is_flushed_when_the_trip_returns(monkeypatch):
    buffered = io.TextIOWrapper(io.BytesIO(), encoding="utf-8")
    watchdog = MemoryPressureWatchdog("test-container")
    monkeypatch.setattr(watchdog, "_kill", lambda: True)

    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(sys, "stdout", buffered)
        watchdog._trip("avg60", 27, 60)

    written = buffered.buffer.getvalue().decode()
    assert "memory stalled 27%" in written
    assert "test-container" in written
    assert "kill requested" in written


def test_trip_is_appended_to_state_file(monkeypatch, tmp_path):
    monkeypatch.setenv("HOME", str(tmp_path))
    for reading in (("avg60", 27, 60), ("avg10", 75, 4)):
        watchdog = MemoryPressureWatchdog("test-container")
        monkeypatch.setattr(watchdog, "_kill", lambda: False)
        watchdog._trip(*reading)

    log = tmp_path / ".local/state/ragon/psi-trips.log"
    lines = log.read_text().splitlines()
    assert len(lines) == 2
    assert "memory stalled 27%" in lines[0]
    assert "memory stalled 75%" in lines[1]


@pytest.mark.parametrize("present", [True, False], ids=["installed", "missing"])
def test_trip_inbox_is_optional(monkeypatch, present):
    watchdog = MemoryPressureWatchdog("test-container")
    lookups, calls = [], []

    def which(command):
        lookups.append(command)
        return command if present else None

    def notify(argv, **kwargs):
        calls.append(argv)
        return SimpleNamespace(wait=lambda **kwargs: 0)

    monkeypatch.setattr("dreamference.vllm_server.psi_watchdog.which", which)
    monkeypatch.setattr("subprocess.Popen", notify)
    monkeypatch.setattr(watchdog, "_kill", lambda: True)

    watchdog._trip("avg60", 27, 60)

    assert lookups == ["coord-inbox"]
    if present:
        assert len(calls) == 1
        assert calls[0][:2] == ["coord-inbox", "add"]
        assert "test-container" in calls[0][2]
    else:
        assert calls == []
    assert watchdog.killed


def _fake_unix_socket(monkeypatch, fake: type) -> None:
    """Puts `fake` where the container service's Unix socket is opened, on Windows too."""
    # Windows has no AF_UNIX, and without it the watchdog never opens the socket.
    monkeypatch.setattr(socket, "AF_UNIX", getattr(socket, "AF_UNIX", 1), raising=False)
    monkeypatch.setattr(socket, "socket", lambda *args: fake())


@pytest.mark.parametrize("running", [False, True], ids=["stopped", "running"])
def test_a_lost_reply_is_checked_only_after_the_fallback_kill(monkeypatch, running):
    requests, commands = [], []
    watchdog = MemoryPressureWatchdog("test-container")
    watchdog._container_id = "container-id"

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
            requests.append(request)

        def recv(self, size):
            raise TimeoutError

    def inspect(argv, **kwargs):
        commands.append(argv)
        if argv[1] == "kill":  # A stopped container cannot be killed; this one cannot either way.
            return SimpleNamespace(wait=lambda timeout: 1)
        return SimpleNamespace(returncode=0, stdout=f"{str(running).lower()}\n")

    socket_path = "/run/test-docker.sock"
    monkeypatch.setenv("DOCKER_HOST", f"unix://{socket_path}")
    _fake_unix_socket(monkeypatch, Socket)
    monkeypatch.setattr("subprocess.run", inspect)
    monkeypatch.setattr("subprocess.Popen", inspect)
    watchdog._unclaimed.clear()  # The reports are not looked at here.

    assert watchdog._kill() is (not running)
    assert requests[0].startswith(b"POST /containers/container-id/kill?")
    assert commands == [
        ["docker", "kill", "container-id"],
        [
            "docker",
            "--host",
            f"unix://{socket_path}",
            "inspect",
            "--format",
            "{{.State.Running}}",
            "container-id",
        ],
    ]


@pytest.fixture
def full_pipe():
    """Standard output is a full pipe that nobody reads, as with a journal that has stopped."""
    read_fd, write_fd = os.pipe()
    os.set_blocking(write_fd, False)
    with contextlib.suppress(BlockingIOError):
        while True:
            os.write(write_fd, b"x" * 4096)
    os.set_blocking(write_fd, True)
    pipe = io.TextIOWrapper(io.FileIO(write_fd, "w", closefd=False), write_through=True)
    with pytest.MonkeyPatch.context() as patch:
        patch.setattr(sys, "stdout", pipe)
        yield write_fd
    os.close(read_fd)  # The blocked writer gets EPIPE and ends.
    for thread in running():
        thread.join(timeout=5)
    os.close(write_fd)


def _trip_file(home):
    path = home / ".local/state/ragon/psi-trips.log"
    path.parent.mkdir(parents=True)
    return path


@linux_only
@pytest.mark.parametrize("stalled", ["journal", "file", "inbox lookup", "inbox launch"])
def test_a_stalled_report_does_not_hold_up_the_kill(monkeypatch, tmp_path, request, stalled):
    monkeypatch.setenv("HOME", str(tmp_path))
    log = _trip_file(tmp_path)
    release, killed = threading.Event(), threading.Event()

    def stall(*args, **kwargs):
        release.wait()
        raise OSError("released")

    if stalled == "journal":
        request.getfixturevalue("full_pipe")
    elif stalled == "file":
        os.mkfifo(log)  # Opening it for writing blocks until somebody reads.
    elif stalled == "inbox lookup":
        monkeypatch.setattr(psi_watchdog, "which", stall)
    else:
        monkeypatch.setattr(psi_watchdog, "which", lambda command: command)
        monkeypatch.setattr("subprocess.Popen", stall)
    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: (0.0, 27.0))
    watchdog = MemoryPressureWatchdog("test-container")
    watchdog._container_id = "container-id"
    monkeypatch.setattr(watchdog, "_look_up", lambda container: None)
    monkeypatch.setattr(watchdog, "_kill", lambda: killed.set() or True)

    assert watchdog.start()
    in_time = killed.wait(REPORT_STALL_KILL_S)

    release.set()
    if stalled == "file":
        os.close(os.open(log, os.O_RDONLY | os.O_NONBLOCK))
    if stalled != "journal":
        watchdog._thread.join(timeout=10)
    assert in_time, f"no kill within {REPORT_STALL_KILL_S} s of the trip"


@pytest.mark.parametrize("route", ["direct", "socket"])
def test_every_report_starts_after_the_first_kill_action(monkeypatch, tmp_path, route):
    monkeypatch.setenv("HOME", str(tmp_path))
    log = tmp_path / ".local/state/ragon/psi-trips.log"
    out = io.StringIO()
    launched, at_kill = [], []

    def reported():
        return {
            "journal": "memory stalled 27%" in out.getvalue(),
            "file": log.exists() and "memory stalled 27%" in log.read_text(),
            "inbox": bool(launched),
        }

    def launch(argv, **kwargs):
        launched.append(argv)
        return SimpleNamespace(wait=lambda **kwargs: 0)

    monkeypatch.setattr(sys, "stdout", out)
    monkeypatch.setattr(psi_watchdog, "which", lambda command: command)
    monkeypatch.setattr("subprocess.Popen", launch)
    watchdog = MemoryPressureWatchdog("test-container")
    watchdog._container_id = "container-id"
    monkeypatch.setattr(watchdog, "_look_up", lambda container: None)
    watchdog._direct_kill_ok = route == "direct"
    monkeypatch.setattr(watchdog, "_kill_cgroup", lambda: at_kill.append(reported()) or True)
    monkeypatch.setattr(watchdog, "_cgroup_empty", lambda: True)
    monkeypatch.setattr(psi_watchdog, "STAYS_DOWN_S", 0.0)
    monkeypatch.setattr(
        watchdog, "_docker_api", lambda action, body=b"": at_kill.append(reported()) or True
    )

    watchdog._trip("avg60", 27, 60)

    assert watchdog.killed
    assert at_kill[0] == {"journal": False, "file": False, "inbox": False}
    assert reported() == {"journal": True, "file": True, "inbox": True}


def test_the_container_calls_before_the_last_kill_share_one_time_limit(monkeypatch):
    # Every call takes almost all the time it is given; the clock only moves by those times.
    clock = [0.0]
    kills = []

    class Socket:
        def __enter__(self):
            return self

        def __exit__(self, *exc):
            pass

        def settimeout(self, seconds):
            self.timeout = seconds

        def connect(self, path):
            clock[0] += self.timeout * 0.9

        def sendall(self, request):
            clock[0] += self.timeout * 0.9

        def recv(self, size):
            clock[0] += self.timeout
            raise TimeoutError

    def docker(argv, **kwargs):
        if "kill" in argv:
            kills.append(clock[0])
            return SimpleNamespace(wait=lambda timeout: 0)
        clock[0] += kwargs["timeout"]
        raise subprocess.TimeoutExpired(argv, kwargs["timeout"])

    monkeypatch.setenv("DOCKER_HOST", "unix:///run/test-docker.sock")
    _fake_unix_socket(monkeypatch, Socket)
    monkeypatch.setattr("subprocess.run", docker)
    monkeypatch.setattr("subprocess.Popen", docker)
    monkeypatch.setattr(psi_watchdog.time, "monotonic", lambda: clock[0])

    watchdog = MemoryPressureWatchdog("test-container")
    watchdog._container_id = "container-id"
    assert watchdog._kill() is True
    assert len(kills) == 1
    assert kills[0] <= WORST_KILL_S


GUARD_PROCESS = """
import sys, time
from pathlib import Path
from dreamference.vllm_server import psi_watchdog

find, found = psi_watchdog.MemoryPressureWatchdog._find_cgroup, []

def finds(guard, container_id):
    find(guard, container_id)
    found.append(container_id)

psi_watchdog.MemoryPressureWatchdog._find_cgroup = finds

def pressure():
    trip = Path(sys.argv[1])
    if not found:
        return 0.0, 0.0
    if not trip.exists():
        trip.write_text(str(time.time()))
        return 0.0, 0.0
    trip.write_text(str(time.time()))
    return 0.0, 27.0

psi_watchdog.read_memory_pressure_full = pressure
raise SystemExit(psi_watchdog.main(["test-container"]))
"""


@linux_only
@pytest.mark.parametrize("status", [0, 1], ids=["killed", "kill fails"])
def test_the_guard_process_kills_in_time_when_nothing_answers(tmp_path, full_pipe, capfd, status):
    # The unit's own process, with a full journal pipe, a trip file that cannot be opened, an
    # inbox command that hangs and a container service that accepts and never answers.
    os.mkfifo(_trip_file(tmp_path))
    write_record("9a" * 32, "test-container", tmp_path)
    tools = tmp_path / "bin"
    tools.mkdir()
    scripts = {
        "docker": f'[ "$1" = inspect ] && echo {"9a" * 32} && exit 0\n'
        f'[ "$*" = "kill {"9a" * 32}" ] && date +%s.%N > "{tmp_path}/killed"\nexit {status}\n',
        "coord-inbox": "exec sleep 60\n",
    }
    for name, body in scripts.items():
        (tools / name).write_text("#!/bin/sh\n" + body)
        (tools / name).chmod(0o755)
    with tempfile.TemporaryDirectory() as short, socket.socket(socket.AF_UNIX) as mute:
        mute.bind(f"{short}/docker.sock")
        mute.listen(8)
        env = {
            "HOME": str(tmp_path),
            "PATH": f"{tools}:/usr/bin:/bin",
            "DOCKER_HOST": f"unix://{short}/docker.sock",
        }
        guard = subprocess.Popen(
            [
                sys.executable,
                "-u",
                "-c",
                GUARD_PROCESS,
                str(tmp_path / "tripped"),
            ],
            stdin=subprocess.DEVNULL,
            stdout=full_pipe,
            env=env,
            cwd=Path(__file__).parents[1],
        )
        try:
            killed = tmp_path / "killed"
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline and not (killed.exists() and killed.read_text()):
                time.sleep(0.05)
            assert killed.exists(), "no kill within 30 s"
            took = float(killed.read_text()) - float((tmp_path / "tripped").read_text())
            with capfd.disabled():
                sys.stderr.write(f"\ntrip to last kill action, nothing answers: {took:.2f} s\n")
            assert took <= WORST_KILL_S
            if status:  # It ends by itself, although the journal never takes its line.
                assert guard.wait(timeout=20) == 1
                return
            guard.terminate()
            assert guard.wait(timeout=10) == 1
        finally:
            guard.kill()
            guard.wait(timeout=10)


FOREGROUND_PROCESS = """
import signal, sys, threading, time
from pathlib import Path
from dreamference.vllm_server import psi_watchdog
from dreamference.vllm_server.unwaited_thread import UnwaitedThread

home, case = Path(sys.argv[1]), sys.argv[2]
install = signal.signal

def observed(number, handler):
    def handled(*args):
        handler(*args)
        (home / "handled").touch()
    return install(number, handled)

def pressure():
    if threading.current_thread() is not threading.main_thread():
        (home / "sample").touch()
    elif case == "stop":
        (home / "reading").touch()
        until = time.monotonic() + 10
        while not (home / "handled").exists() and time.monotonic() < until:
            time.sleep(0.005)
    return 0.0, 27.0 if case == "stop" else 0.0

start, refused = UnwaitedThread.start, []

def scheduled(thread):
    start(thread)
    if case == "stop" and thread.name == "psi-watchdog":
        thread.join(3)  # The sampler runs first.
    if case == "memory" and thread.name == "psi-report" and not refused:
        import _testcapi
        refused.append(thread)
        time.sleep(0.3)  # The main thread and the new one wait by now and allocate nothing.
        _testcapi.set_nomemory(0, 1)  # The next allocation of this process fails.

signal.signal, UnwaitedThread.start = observed, scheduled
psi_watchdog.read_memory_pressure_full = pressure
begin = psi_watchdog.MemoryPressureWatchdog.start

def bound(guard):  # As after a healthy minute.
    guard._container_id = "container-id"
    return begin(guard)

psi_watchdog.MemoryPressureWatchdog.start = bound
psi_watchdog.MemoryPressureWatchdog._resolve = lambda *_: None
if case == "lost":
    psi_watchdog.MemoryPressureWatchdog._run = lambda guard: None
raise SystemExit(psi_watchdog.main(["stand-in"]))
"""


@contextlib.contextmanager
def _foreground(home, case, **env):
    with (
        (home / "out").open("w") as out,
        subprocess.Popen(
            [sys.executable, "-u", "-c", FOREGROUND_PROCESS, str(home), case],
            stdout=out,
            stderr=out,
            env={"HOME": str(home), "PATH": str(home), **env},
            cwd=Path(__file__).parents[1],
        ) as guard,
    ):
        try:
            yield guard
        finally:
            guard.kill()


def _appears(path, guard, seconds=10):
    deadline = time.monotonic() + seconds
    while not path.exists() and guard.poll() is None and time.monotonic() < deadline:
        time.sleep(0.005)
    return path.exists()


@linux_only
def test_a_stop_the_guard_process_took_before_its_sampler_ran_prevents_the_kill(tmp_path):
    docker = tmp_path / "docker"
    docker.write_text('#!/bin/sh\n[ "$1" = kill ] && kill -KILL "$TARGET_PID"\n')
    docker.chmod(0o755)
    with subprocess.Popen(["sleep", "60"]) as target:
        try:
            with _foreground(
                tmp_path,
                "stop",
                TARGET_PID=str(target.pid),
                DOCKER_HOST=f"unix://{tmp_path}/none",
            ) as guard:
                assert _appears(tmp_path / "reading", guard)
                guard.terminate()
                code = guard.wait(timeout=20)
            seen = code, target.poll(), (tmp_path / "out").read_text()
        finally:
            target.kill()
    assert seen == (0, None, "")


@linux_only
def test_the_guard_process_samples_on_after_memory_ran_out_behind_a_report_thread(tmp_path):
    pytest.importorskip("_testcapi")
    with _foreground(tmp_path, "memory") as guard:
        assert _appears(tmp_path / "sample", guard), (tmp_path / "out").read_text()
        guard.terminate()
        assert guard.wait(timeout=20) == 0


@linux_only
def test_the_guard_process_without_a_sampler_ends_with_an_error(tmp_path):
    with _foreground(tmp_path, "lost") as guard:
        assert guard.wait(timeout=20) == 3
    assert "stopped sampling" in (tmp_path / "out").read_text()


# A real SIGTERM at each step of the foreground wait in turn, each in a fork of one process.
# Python runs the handler in the main thread between two steps of whatever that thread does: a
# handler that takes a lock the wait holds never returns.
SIGNAL_PROCESS = """
import os, signal, sys, threading, time
from dreamference.vllm_server import psi_watchdog

STEP_LIMIT_S, IDLE_S = 5.0, 2.0
psi_watchdog.read_memory_pressure_full = lambda: (0.0, 0.0)
psi_watchdog.SAMPLER_CHECK_S = 0.05
guard = psi_watchdog.MemoryPressureWatchdog
guard._resolve = lambda *_: None
start, steps = guard.start, []


def started(watchdog):
    try:
        return start(watchdog)
    finally:
        steps.append("start() returned")  # Every later step of the main thread is the wait's.


def where(frame, event, arg):
    name = getattr(arg, "__qualname__", "?") + " " if event == "c_call" else ""
    return f"{event} {name}at {os.path.basename(frame.f_code.co_filename)}:{frame.f_lineno}"


def in_a_fork(on_step, report):
    # Runs main() in a fork that traces each step of its main thread; gives its pid and output.
    sys.stdout.flush()
    read, write = os.pipe()
    pid = os.fork()
    if pid:
        os.close(write)
        return pid, read
    os.close(read)
    out = os.fdopen(write, "w", buffering=1)

    def trace(frame, event, arg):
        if steps:  # A line, call or return in Python.
            on_step(out, frame, event, arg)
        return trace

    def profile(frame, event, arg):
        if steps and event == "c_call":  # A call into C.
            on_step(out, frame, event, arg)

    report(out)
    guard.start = started
    sys.settrace(trace)
    sys.setprofile(profile)
    code = psi_watchdog.main(["stand-in"])
    sys.settrace(None)
    sys.setprofile(None)
    out.write(f"main() returned {code}\\n")
    os._exit(0)


def finished(pid, read, limit_s):
    deadline = time.monotonic() + limit_s
    while os.waitpid(pid, os.WNOHANG) == (0, 0):
        if time.monotonic() > deadline:
            os.kill(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
            break
        time.sleep(0.005)
    with os.fdopen(read) as out:
        return out.read().splitlines()


def counted(out, frame, event, arg):
    # One round of the wait: until its first line comes again, or the main thread waits for good.
    step = where(frame, event, arg)
    if event == "line" and step == next((s for s in steps if s.startswith("line ")), None):
        out.write(f"{len(steps) - 1}\\n")
        os._exit(0)
    steps.append(step)


def idle(out):
    def watch():
        seen = -1
        while seen != len(steps):
            seen = len(steps)
            time.sleep(IDLE_S)
        out.write(f"{len(steps) - 1}\\n")
        os._exit(0)

    threading.Thread(target=watch, daemon=True).start()


lines = finished(*in_a_fork(counted, idle), limit_s=60)
assert lines and lines[-1].isdigit(), lines
total = int(lines[-1])
assert total > 2, total
for number in range(1, total + 1):

    def at(out, frame, event, arg, number=number):
        steps.append(where(frame, event, arg))
        if len(steps) - 1 == number:
            out.write(f"SIGTERM at step {number} of {total}, {steps[-1]}\\n")
            signal.raise_signal(signal.SIGTERM)  # A real one; its handler runs before this returns.
            out.write("handled\\n")

    lines = finished(*in_a_fork(at, lambda out: None), limit_s=STEP_LIMIT_S)
    if lines[-2:] != ["handled", "main() returned 0"]:
        print(*lines, "expected: handled, then main() returned 0", sep="\\n")
        raise SystemExit(1)


def later(out):
    # The unit's stop from outside, once the main thread waits.
    def send():
        while not steps:
            time.sleep(0.01)
        time.sleep(0.2)
        out.write("SIGTERM while it waits\\n")
        os.kill(os.getpid(), signal.SIGTERM)

    threading.Thread(target=send, daemon=True).start()


lines = finished(*in_a_fork(lambda *step: None, later), limit_s=STEP_LIMIT_S)
assert lines[-1:] == ["main() returned 0"], lines
print(f"a stop at each of {total} steps and one while it waited ended main()")
"""


@linux_only
def test_a_stop_signal_that_interrupts_the_wait_for_it_does_not_block(tmp_path):
    run = subprocess.run(
        [sys.executable, "-c", SIGNAL_PROCESS],
        capture_output=True,
        text=True,
        timeout=600,
        env={"HOME": str(tmp_path), "PATH": str(tmp_path)},
        cwd=Path(__file__).parents[1],
    )
    assert run.returncode == 0, run.stdout + run.stderr
    assert "ended main()" in run.stdout


# One failed allocation in each statement of the module that runs while a child does.
CHILD_PROCESS = """
import json, subprocess, sys, threading, time
import _testcapi
from dreamference.vllm_server import psi_watchdog
from dreamference.vllm_server.unwaited_thread import UnwaitedThread

command, room, skip = sys.argv[1], sys.argv[2], int(sys.argv[3])
source = psi_watchdog.__file__
LIMIT_S = 0.15
psi_watchdog.REPORT_HOLD_S = 0.03
psi_watchdog.DOCKER_CLI_LIMIT_S = psi_watchdog.INBOX_TIMEOUT_S = LIMIT_S
psi_watchdog.which = lambda command: command
sys.unraisablehook = lambda *_: None
# Put in once, before any thread, and never taken out: a thread that allocates while the hook is
# swapped can crash Python. This one refuses nothing until it is told to.
FAR = 1 << 30
_testcapi.set_nomemory(FAR, 0)
popen, children = subprocess.Popen, []

def launch(argv, **kwargs):
    children.append(popen(["sleep", "60"], **kwargs))
    return children[-1]

subprocess.Popen = launch
start = UnwaitedThread.start

def no_room(thread):
    raise RuntimeError("can't start new thread")

def attempt(cut):
    guard = psi_watchdog.MemoryPressureWatchdog("stand-in")
    guard._container_id = "container-id"
    guard._unclaimed = dict.fromkeys(guard._unclaimed, lambda line: None)
    guard._report_outcome = lambda *_: None
    guard._trip_reading = ("avg60", 27.0, 60.0)
    UnwaitedThread.start = start
    if room == "threads":  # There before the walk; with "room" they start during it.
        guard._start_reports()
    if room != "room":
        UnwaitedThread.start = no_room
    seen = []
    before = len(children)

    def trace(frame, event, _):
        if frame.f_code.co_filename != source:
            return None
        if event == "line" and len(children) > before:
            seen.append((frame.f_code.co_name, frame.f_lineno))
            if len(seen) == cut:
                sys.settrace(None)
                _testcapi.set_nomemory(skip, skip + 1)
        return trace

    began = time.monotonic()
    sys.settrace(trace)
    try:
        if command == "docker":
            guard._docker_cli("kill")
        else:
            guard._report_to_inbox("line")
    except Exception:
        pass
    finally:
        sys.settrace(None)
        _testcapi.set_nomemory(FAR, 0)
    took = time.monotonic() - began
    child = children[-1]
    left = child.returncode is None or took > LIMIT_S + 2.5
    if child.poll() is None:
        child.kill()
        child.wait()
    guard._reports_due.set()
    guard._kill_over.set()
    for thread in guard._report_threads.values():
        if thread is not None:
            thread.join(5)
    return seen, left

cut, bad = 0, []
while True:
    cut += 1
    seen, left = attempt(cut)
    if left:
        bad.append(seen[-1])
    if len(seen) < cut:
        break
print(json.dumps({"cuts": cut - 1, "bad": bad}))
"""


@linux_only
@pytest.mark.parametrize("skip", [0, 1, 2, 5])
@pytest.mark.parametrize(
    ("command", "room"),
    [("docker", "threads"), ("docker", "none"), ("docker", "room"), ("inbox", "none")],
)
def test_a_child_is_reaped_at_its_deadline_wherever_memory_runs_out(tmp_path, command, room, skip):
    pytest.importorskip("_testcapi")
    walk = subprocess.run(
        [sys.executable, "-c", CHILD_PROCESS, command, room, str(skip)],
        capture_output=True,
        text=True,
        timeout=120,
        env={"HOME": str(tmp_path), "PATH": os.environ["PATH"]},
        cwd=Path(__file__).parents[1],
    )
    assert walk.returncode == 0, walk.stderr
    seen = json.loads(walk.stdout)
    assert seen["cuts"] > (10 if command == "docker" else 2)
    assert seen["bad"] == [], "a child that outlived its deadline or was not reaped"


# One failed allocation at each point of the start of the threads, their own first steps included.
START_PROCESS = """
import faulthandler, json, sys, time
import _testcapi
from dreamference.vllm_server import psi_watchdog

faulthandler.dump_traceback_later(30, exit=True)  # What stands still, if anything does.
sys.unraisablehook = lambda *_: None
# As above.
FAR = 1 << 30
_testcapi.set_nomemory(FAR, 0)
pressure = [0.0, 0.0]
psi_watchdog.read_memory_pressure_full = lambda: tuple(pressure)

def within(seconds, check):
    until = time.monotonic() + seconds
    while time.monotonic() < until and not check():
        time.sleep(0.001)
    return check()

def attempt(skip):
    pressure[1] = 0.0
    sent = []
    guard = psi_watchdog.MemoryPressureWatchdog("stand-in", sample_interval_s=0.01)
    guard._unclaimed = {name: lambda line, name=name: sent.append(name) for name in guard._unclaimed}
    guard._resolve = lambda *_: None
    guard._container_id = "container-id"
    guard._kill = lambda: True
    if sys.argv[1] == "reports":
        _testcapi.set_nomemory(skip, skip + 1)
        try:
            guard._start_reports()
        except MemoryError:  # Before the first thread; every caller goes on after an error.
            pass
        time.sleep(0.002)
        _testcapi.set_nomemory(FAR, 0)
        guard._trip("avg60", 27.0, 60.0)
        guard._settled.wait(5)
        return sorted(sent) == ["file", "inbox", "journal"]
    refused = False
    _testcapi.set_nomemory(skip, skip + 1)
    try:
        guard.start()
    except (MemoryError, RuntimeError):
        refused = True
    time.sleep(0.002)
    _testcapi.set_nomemory(FAR, 0)
    pressure[1] = 27.0
    if refused:  # The caller knows that nobody watches.
        guard.stop()
        return sent == []
    return within(5, lambda: guard.sampler_lost() or guard.killed and len(sent) == 3)

print(json.dumps([skip for skip in range(120) if not attempt(skip)]))
"""


@linux_only
@pytest.mark.parametrize("starts", ["reports", "sampler"])
def test_a_thread_that_runs_out_of_memory_as_it_starts_holds_up_nobody(tmp_path, starts):
    pytest.importorskip("_testcapi")
    walk = subprocess.run(
        [sys.executable, "-c", START_PROCESS, starts],
        capture_output=True,
        text=True,
        timeout=120,
        env={"HOME": str(tmp_path), "PATH": str(tmp_path)},
        cwd=Path(__file__).parents[1],
    )
    assert walk.returncode == 0, walk.stderr
    assert json.loads(walk.stdout) == [], "allocations whose failure cost more than a thread"


def test_whoever_waits_for_a_thread_wakes_as_it_ends(monkeypatch):
    monkeypatch.setattr(unwaited_thread, "LOOK_S", 30.0)  # Not by looking again.
    go_on = threading.Event()
    thread = UnwaitedThread(go_on.wait, "psi-test", (10,))
    assert not thread.is_alive()
    thread.start()
    thread.join(timeout=0.05)
    assert thread.is_alive()
    threading.Timer(0.2, go_on.set).start()
    began = time.monotonic()
    thread.join(timeout=20)

    assert not thread.is_alive()
    assert time.monotonic() - began < 5


GATE_PROCESS = """
import threading, _testcapi
from dreamference.vllm_server.open_once_gate import OpenOnceGate

gate, waiting = OpenOnceGate(), []
threads = [threading.Thread(target=lambda: waiting.append(gate.wait(10))) for _ in range(3)]
[thread.start() for thread in threads]
closed = gate.is_set(), gate.wait(0.01)
_testcapi.set_nomemory(0)  # From here on every allocation fails.
first = gate.set()
second = gate.set()
_testcapi.remove_mem_hooks()
[thread.join(10) for thread in threads]
assert closed == (False, False)
assert (first, second, gate.is_set(), gate.wait(0)) == (True, False, True, True)
assert waiting == [True] * 3
"""


@linux_only
def test_opening_a_gate_needs_no_memory_and_wakes_everyone_who_waits():
    pytest.importorskip("_testcapi")
    done = subprocess.run(
        [sys.executable, "-c", GATE_PROCESS],
        capture_output=True,
        text=True,
        timeout=60,
        cwd=Path(__file__).parents[1],
    )
    assert done.returncode == 0, done.stderr


@linux_only
def test_a_full_disk_costs_only_the_reports_it_holds(monkeypatch, tmp_path):
    monkeypatch.setenv("HOME", str(tmp_path))
    _trip_file(tmp_path).symlink_to("/dev/full")
    launched = []
    monkeypatch.setattr(psi_watchdog, "which", lambda command: command)
    monkeypatch.setattr(
        "subprocess.Popen",
        lambda argv, **kwargs: launched.append(argv) or SimpleNamespace(wait=lambda **kwargs: 0),
    )
    watchdog = MemoryPressureWatchdog("test-container")
    monkeypatch.setattr(watchdog, "_kill", lambda: True)

    with (
        io.FileIO("/dev/full", "w") as full,
        pytest.MonkeyPatch.context() as patch,
    ):
        patch.setattr(sys, "stdout", io.TextIOWrapper(full, write_through=True))
        watchdog._trip("avg60", 27, 60)

    assert watchdog.killed
    assert len(launched) == 1


def test_a_fallback_kill_that_hangs_does_not_hide_the_trip(monkeypatch, tmp_path):
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(psi_watchdog, "REPORT_HOLD_S", 0.1)
    log = tmp_path / ".local/state/ragon/psi-trips.log"
    seen = []

    def hang(timeout):
        time.sleep(min(timeout, 2))
        seen.append(log.exists() and log.read_text())
        raise subprocess.TimeoutExpired("docker kill", timeout)

    monkeypatch.setattr(psi_watchdog, "which", lambda command: None)
    monkeypatch.setattr(
        "subprocess.Popen", lambda argv, **kwargs: SimpleNamespace(wait=hang, kill=lambda: None)
    )
    watchdog = MemoryPressureWatchdog("test-container")
    watchdog._container_id = "container-id"
    monkeypatch.setattr(watchdog, "_look_up", lambda container: None)
    monkeypatch.setattr(watchdog, "_docker_api", lambda action, body=b"": False)
    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: (0.0, 27.0))

    assert watchdog.start()
    watchdog._thread.join(timeout=20)

    assert "memory stalled 27%" in seen[1]
    assert watchdog.tripped and not watchdog.killed


def test_the_report_threads_end_with_a_watchdog_that_never_fired(monkeypatch):
    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: (0.0, 0.0))
    watchdog = MemoryPressureWatchdog("test-container", sample_interval_s=0.01)
    monkeypatch.setattr(watchdog, "_resolve", lambda *_: None)
    assert watchdog.start()
    deadline = time.monotonic() + 10
    while not all(threads := list(watchdog._report_threads.values())) or len(threads) < 3:
        assert time.monotonic() < deadline, threads
        time.sleep(0.01)

    watchdog.stop()

    for thread in threads:
        thread.join(timeout=5)
        assert not thread.is_alive()


@pytest.mark.parametrize("fails", ["inspect", "create", "start"])
def test_the_box_proof_removes_its_containers_when_the_setup_fails(monkeypatch, tmp_path, fails):
    proof = runpy.run_path(str(Path(__file__).with_name("psi_watchdog_box.py")))["_run"]
    live = set()

    def docker(*argv):
        if argv[0] == fails:
            raise subprocess.CalledProcessError(1, ["docker", fails])
        if argv[0] in ("run", "create"):
            live.add(argv[0])  # Its ID.
            return argv[0]
        if argv[0] == "inspect":
            return json.dumps([{"Running": True, "StartedAt": "before"}, 0])
        assert argv[:2] == ("rm", "-f")
        live.difference_update(argv[2:])
        return ""

    def start(argv, **kwargs):
        raise OSError("docker is missing")

    monkeypatch.setitem(proof.__globals__, "_docker", docker)
    monkeypatch.setitem(proof.__globals__, "_prepare_backing_file", lambda: tmp_path / "load")
    monkeypatch.setattr("subprocess.Popen", start)
    with pytest.raises((OSError, subprocess.CalledProcessError)):
        proof(None, False, "unless-stopped")

    assert live == set()
