"""Memory-pressure watchdog stop and trip behavior."""

import contextlib
import io
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.vllm_server import psi_watchdog
from dreamference.vllm_server.psi_watchdog import MemoryPressureWatchdog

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


def test_trip_is_flushed_before_kill_returns(monkeypatch):
    real_stdout = sys.stdout
    buffered = io.TextIOWrapper(io.BytesIO(), encoding="utf-8")
    monkeypatch.setattr(sys, "stdout", buffered)
    watchdog = MemoryPressureWatchdog("test-container")
    seen = []

    def kill():
        seen.append(buffered.buffer.getvalue().decode())
        return True

    monkeypatch.setattr(watchdog, "_kill", kill)
    watchdog._trip("avg60", 27, 60)

    monkeypatch.setattr(sys, "stdout", real_stdout)
    assert "memory stalled 27%" in seen[0]
    assert "test-container" in seen[0]
    assert "kill requested" in seen[0]


def test_trip_is_appended_to_state_file(monkeypatch, tmp_path):
    monkeypatch.setenv("HOME", str(tmp_path))
    watchdog = MemoryPressureWatchdog("test-container")
    monkeypatch.setattr(watchdog, "_kill", lambda: False)

    watchdog._trip("avg60", 27, 60)
    watchdog._trip("avg10", 75, 4)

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


@pytest.mark.parametrize("running", [False, True], ids=["stopped", "running"])
def test_socket_kill_verifies_after_reply_timeout(monkeypatch, running):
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
        return SimpleNamespace(returncode=0, stdout=f"{str(running).lower()}\n")

    socket_path = "/run/test-docker.sock"
    monkeypatch.setenv("DOCKER_HOST", f"unix://{socket_path}")
    monkeypatch.setattr("socket.socket", lambda *args: Socket())
    monkeypatch.setattr("subprocess.run", inspect)

    assert watchdog._kill_via_docker_socket() is (not running)
    assert requests[0].startswith(b"POST /containers/container-id/kill?")
    assert commands == [
        [
            "docker",
            "--host",
            f"unix://{socket_path}",
            "inspect",
            "--format",
            "{{.State.Running}}",
            "container-id",
        ]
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
    for thread in threading.enumerate():
        if thread.name.startswith("psi-"):
            thread.join(timeout=5)
    os.close(write_fd)


def _trip_file(home):
    path = home / ".local/state/ragon/psi-trips.log"
    path.parent.mkdir(parents=True)
    return path


@linux_only
@pytest.mark.parametrize("stalled", ["journal", "file", "inbox lookup", "inbox launch"])
@pytest.mark.xfail(strict=True, reason="bug #1651: a stalled report holds up the kill")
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
@pytest.mark.xfail(strict=True, reason="bug #1652: no test pins the order of kill and reports")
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
    watchdog._direct_kill_ok = route == "direct"
    monkeypatch.setattr(watchdog, "_read_cgroup_pids", lambda: [10001])
    monkeypatch.setattr(psi_watchdog.os, "kill", lambda pid, sig: at_kill.append(reported()))
    monkeypatch.setattr(
        watchdog, "_docker_api", lambda action, body=b"": at_kill.append(reported()) or True
    )

    watchdog._trip("avg60", 27, 60)

    assert watchdog.killed
    assert at_kill[0] == {"journal": False, "file": False, "inbox": False}
    assert reported() == {"journal": True, "file": True, "inbox": True}


@pytest.mark.xfail(strict=True, reason="bug #1659: each container call has its own full timeout")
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
            return SimpleNamespace(returncode=0)
        clock[0] += kwargs["timeout"]
        raise subprocess.TimeoutExpired(argv, kwargs["timeout"])

    monkeypatch.setenv("DOCKER_HOST", "unix:///run/test-docker.sock")
    monkeypatch.setattr("socket.socket", lambda *args: Socket())
    monkeypatch.setattr("subprocess.run", docker)
    monkeypatch.setattr(psi_watchdog.time, "monotonic", lambda: clock[0])

    assert MemoryPressureWatchdog("test-container")._kill()
    assert len(kills) == 1
    assert kills[0] <= WORST_KILL_S


GUARD_PROCESS = """
import sys, time
from pathlib import Path
from dreamference.vllm_server import psi_watchdog

def pressure():
    trip = Path(sys.argv[1])
    if not trip.exists():
        trip.write_text(str(time.time()))
        return 0.0, 0.0
    trip.write_text(str(time.time()))
    return 0.0, 27.0

psi_watchdog.read_memory_pressure_full = pressure
raise SystemExit(psi_watchdog.main(["test-container"]))
"""


@linux_only
@pytest.mark.xfail(strict=True, reason="bug #1651: a stalled report holds up the kill")
def test_the_guard_process_kills_in_time_when_nothing_answers(tmp_path, full_pipe, capfd):
    # The unit's own process, with a full journal pipe, a trip file that cannot be opened, an
    # inbox command that hangs and a container service that accepts and never answers.
    os.mkfifo(_trip_file(tmp_path))
    tools = tmp_path / "bin"
    tools.mkdir()
    scripts = {
        "docker": f'[ "$1" = kill ] && date +%s.%N > "{tmp_path}/killed"\nexit 0\n',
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
            [sys.executable, "-u", "-c", GUARD_PROCESS, str(tmp_path / "tripped")],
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
            guard.terminate()
            assert guard.wait(timeout=10) == 1
        finally:
            guard.kill()
            guard.wait(timeout=10)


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
