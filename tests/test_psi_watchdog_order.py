"""The order of the memory watchdog's start, kill, reports and stop, one test or more per state.

The rule: the sampler starts before the reports; the kill comes before every report; the reports
wait for nothing after the kill; only the outcome waits for the result. A stop during a trip
leaves the kill's last action and the record behind.
"""

import contextlib
import io
import os
import signal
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

NOTHING = {"journal": 0, "file": 0, "inbox": 0}
ONCE = {"journal": 1, "file": 1, "inbox": 1}
TRIP = "memory stalled 27%"
SOON_S = 3.0
# A stop during a trip ends before PsiGuardUnit's `systemctl stop` gives up after 15 s.
STOP_LIMIT_S = 14.0

linux_only = pytest.mark.skipif(sys.platform != "linux", reason="Linux processes and FIFOs")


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
        self.hangs = {}  # what -> set once it hangs
        self.release = threading.Event()
        self.pressure = threading.Event()
        self.outcomes = []
        self.guard = guard = MemoryPressureWatchdog(
            "model", sample_interval_s=0.01, on_trip=lambda *trip: self.outcomes.append(trip)
        )
        guard._container_id = "original-id"
        guard._direct_kill_ok = route == "direct"
        monkeypatch.setattr(guard, "_read_cgroup_pids", lambda: [10001, 10002])
        monkeypatch.setattr(guard, "_ensure_cgroup_resolved", lambda: None)
        monkeypatch.setattr(guard, "_docker_api", self._api)
        monkeypatch.setattr(psi_watchdog, "sys", SimpleNamespace(stdout=self.out))
        monkeypatch.setattr(psi_watchdog.os, "kill", lambda pid, sig: self._act("signal", pid))
        monkeypatch.setattr(psi_watchdog.subprocess, "run", self._docker)
        monkeypatch.setattr(psi_watchdog.subprocess, "Popen", self._inbox)
        monkeypatch.setattr(psi_watchdog, "which", lambda command: command)
        monkeypatch.setattr(
            psi_watchdog,
            "read_memory_pressure_full",
            lambda: (0.0, 27.0) if self.pressure.is_set() else (0.0, 0.0),
        )

    def record(self):
        """How often each destination has the trip line."""
        return {
            "journal": self.out.getvalue().count(TRIP),
            "file": self.log.read_text().count(TRIP) if self.log.exists() else 0,
            "inbox": len(self.notices),
        }

    def hang(self, what):
        self.hangs[what] = threading.Event()
        return self.hangs[what]

    def did(self):
        return [what for what, _, _ in self.actions]

    def trip(self):
        assert self.guard.start()
        self.pressure.set()

    def end(self):
        self.release.set()
        self.guard._thread.join(timeout=10)
        assert not self.guard._thread.is_alive()

    def _act(self, what, target):
        self.actions.append((what, target, self.record()))
        if what in self.hangs:
            self.hangs[what].set()
            self.release.wait(30)

    def _api(self, action, body=b""):
        what = "api " + action.partition("?")[0]
        self._act(what, self.guard._container_id or self.guard.container_name)
        return self.answers[what]

    def _docker(self, argv, **kwargs):
        what = next(word for word in argv if word in ("kill", "update", "inspect"))
        self._act(what, argv[-1])
        return SimpleNamespace(returncode=0, stdout="")

    def _inbox(self, argv, **kwargs):
        self.notices.append(argv)
        return SimpleNamespace(wait=lambda **kwargs: 0)


@pytest.fixture
def host(monkeypatch, tmp_path, request):
    stand_in = Host(monkeypatch, tmp_path, getattr(request, "param", "direct"))
    yield stand_in
    stand_in.release.set()
    stand_in.guard._stop.set()


def _within(seconds, check):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline and not check():
        time.sleep(0.01)
    return check()


def _waiting_reports():
    return [thread for thread in threading.enumerate() if thread.name == "psi-report"]


def _limit_threads(monkeypatch, refuse):
    """Lets Thread.start() raise, as it does without room for a stack, where `refuse` says so."""
    start = threading.Thread.start

    def limited(thread):
        if refuse(thread):
            raise RuntimeError("can't start new thread")
        start(thread)

    monkeypatch.setattr(threading.Thread, "start", limited)


# Start


@pytest.mark.xfail(strict=True, reason="bug #1683: optional report threads are left waiting")
def test_a_sampler_that_cannot_start_leaves_nothing_waiting(monkeypatch, host):
    before = set(_waiting_reports())
    _limit_threads(monkeypatch, lambda thread: thread.name == "psi-watchdog")

    with pytest.raises(RuntimeError, match="can't start new thread"):
        host.guard.start()

    assert set(_waiting_reports()) <= before
    host.guard.stop()  # The caller's cleanup still works.
    assert not host.guard.tripped


SMALL_PROCESS = """
import resource, sys, threading
from pathlib import Path
from dreamference.vllm_server import psi_watchdog

psi_watchdog.read_memory_pressure_full = lambda: (0.0, 27.0)
threading.stack_size(4 << 20)
guard = psi_watchdog.MemoryPressureWatchdog("stand-in")
killed = threading.Event()
guard._kill = lambda: killed.set() or True
status = Path("/proc/self/status").read_text().splitlines()
size = int(next(line for line in status if line.startswith("VmSize:")).split()[1]) * 1024
resource.setrlimit(resource.RLIMIT_AS, (size + (7 << 20), size + (7 << 20)))
assert guard.start()
assert killed.wait(5)
guard.stop()
"""


@pytest.mark.xfail(strict=True, reason="bug #1683: can't start new thread")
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


# Stop without a trip


# Kill, then reports, then outcome


@pytest.mark.xfail(strict=True, reason="bug #1686: no report while docker update is silent")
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


# The container that is named


@pytest.mark.xfail(strict=True, reason="bug #1685: the replacement container is stopped")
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
        return SimpleNamespace(returncode=int(not was_running))

    monkeypatch.setenv("DOCKER_HOST", "unix:///stand-in")
    monkeypatch.setattr(
        psi_watchdog,
        "socket",
        SimpleNamespace(AF_UNIX=1, SOCK_STREAM=1, socket=lambda *args: Socket()),
    )
    monkeypatch.setattr(psi_watchdog.subprocess, "run", docker)

    assert guard._kill()
    assert running == {"original-id": False, "new-id": True}


@pytest.mark.xfail(strict=True, reason="bug #1685: the guard moves to the replacement container")
def test_a_resolved_id_is_kept_while_its_cgroup_is_not_found(monkeypatch, tmp_path):
    # The name moves to a new container in between; the guard stays with the one it resolved.
    owner, asked = ["original-id"], []

    def docker(argv, **kwargs):
        asked.append(argv)
        return SimpleNamespace(returncode=0, stdout=owner[0] + "\n")

    monkeypatch.setattr(psi_watchdog, "CGROUP_PROCS_CANDIDATES", (str(tmp_path / "{id}"),))
    monkeypatch.setattr(psi_watchdog.subprocess, "run", docker)
    guard = MemoryPressureWatchdog("model")
    guard._ensure_cgroup_resolved()
    owner[0] = "new-id"
    guard._ensure_cgroup_resolved()
    assert guard._container_id == "original-id" and guard._cgroup_procs is None

    (tmp_path / "original-id").write_text("")
    guard._ensure_cgroup_resolved()
    assert guard._cgroup_procs == str(tmp_path / "original-id")
    assert len(asked) == 1


# Stop during a trip


@pytest.mark.xfail(strict=True, reason="bug #1686: no trip record after a stop")
def test_a_stop_during_the_restart_policy_update_returns_with_the_record(host):
    updating = host.hang("update")
    host.trip()
    assert updating.wait(SOON_S)

    began = time.monotonic()
    host.guard.stop()
    assert time.monotonic() - began < SOON_S  # Not the 30 s of the update.
    assert host.record() == ONCE
    assert host.outcomes == []


@pytest.mark.xfail(strict=True, reason="bug #1686: no trip record after a stop")
@pytest.mark.parametrize("host", ["fallback"], indirect=True)
def test_a_stop_during_an_unanswered_request_waits_for_the_fallback(host):
    asked = host.hang("api kill")
    host.trip()
    assert asked.wait(SOON_S)
    threading.Timer(0.5, host.release.set).start()

    host.guard.stop()

    assert host.did() == ["api kill", "kill"]
    assert host.record() == ONCE


GUARD_PROCESS = """
import sys
from pathlib import Path
from dreamference.vllm_server import psi_watchdog

home = Path(sys.argv[1])
psi_watchdog.CGROUP_PROCS_CANDIDATES = (str(home / "{id}.procs"),)
asked = home / "docker.log"

def pressure():
    resolved = asked.exists() and "inspect" in asked.read_text()
    return (0.0, 27.0) if resolved else (0.0, 0.0)

psi_watchdog.read_memory_pressure_full = pressure
raise SystemExit(psi_watchdog.main(["model"]))
"""


@pytest.mark.xfail(strict=True, reason="bug #1686: no trip record after a stop")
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
    asked, noticed = tmp_path / "docker.log", tmp_path / "inbox.log"
    log = tmp_path / ".local/state/ragon/psi-trips.log"
    if stalled == "file":
        log.parent.mkdir(parents=True)
        os.mkfifo(log)
    tools = tmp_path / "bin"
    tools.mkdir()
    scripts = {
        "docker": f'echo "$@" >> "{asked}"\n[ "$1" = inspect ] && echo original-id && exit 0\n'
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
            (tmp_path / "original-id.procs").write_text(f"{container.pid}\n")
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
                step = "update --restart=no original-id" if at == "update" else "kill original-id"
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
        assert said(asked, "kill original-id")
    assert "model" not in asked.read_text().replace("inspect --format {{.Id}} model", "")
    assert (tmp_path / "out").read_text().count(TRIP) == 1
    assert said(noticed, TRIP)
    if stalled != "file":
        assert log.read_text().count(TRIP) == 1
