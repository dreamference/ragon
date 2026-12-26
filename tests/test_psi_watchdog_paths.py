"""The PSI watchdog's reading, cgroup resolution and kill paths, driven one method at a time.

None of these start the watchdog's thread: each calls the method under test directly, with the
kernel files, `docker`, `os.kill` and Docker's socket replaced by stand-ins under tmp.
"""

import io
import json
import re
import shutil
import socket
import subprocess
import tempfile
import threading
import time
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.config import container_restart
from dreamference.vllm_server import psi_watchdog
from dreamference.vllm_server.psi_watchdog import MemoryPressureWatchdog
from dreamference.vllm_server.unwaited_thread import UnwaitedThread


@pytest.fixture
def pressure_file(tmp_path, monkeypatch):
    path = tmp_path / "memory"
    monkeypatch.setattr(psi_watchdog, "PSI_MEMORY_PATH", str(path))
    return path


@pytest.fixture
def no_docker_cli(monkeypatch):
    """Every `docker` command fails; the commands asked for are recorded."""
    calls = []

    def run(cmd, **kwargs):
        calls.append(cmd)
        return subprocess.CompletedProcess(cmd, 1, stdout="", stderr="")

    def popen(cmd, **kwargs):
        calls.append(cmd)
        return SimpleNamespace(wait=lambda timeout: 1)

    monkeypatch.setattr(psi_watchdog.subprocess, "run", run)
    monkeypatch.setattr(psi_watchdog.subprocess, "Popen", popen)
    return calls


def _eperm(pid, sig):
    raise PermissionError(1, "Operation not permitted")


def _gone(pid, sig):
    raise ProcessLookupError(3, "No such process")


@pytest.mark.parametrize(
    ("content", "expected"),
    [
        (
            "some avg10=1.00 avg60=2.00 avg300=0.00 total=1\n"
            "full avg10=3.50 avg60=4.25 avg300=0.00 total=1\n",
            (3.5, 4.25),
        ),
        # Only the `some` line: the kernel always writes both, so this is not PSI as it should be.
        ("some avg10=1.00 avg60=2.00 avg300=0.00 total=1\n", None),
        ("full avg10=3.50 avg300=0.00 total=1\n", None),
        ("full avg10=high avg60=4.25 avg300=0.00 total=1\n", None),
    ],
)
def test_only_a_full_line_with_both_averages_is_a_reading(pressure_file, content, expected):
    pressure_file.write_text(content, encoding="utf-8")
    assert psi_watchdog.read_memory_pressure_full() == expected


def test_a_kernel_without_psi_gives_no_reading_and_no_sample(pressure_file):
    assert psi_watchdog.read_memory_pressure_full() is None
    wd = MemoryPressureWatchdog("test-container")
    assert wd._sample(123.0) is None
    assert wd.tripped is False


def test_avg10_at_the_default_limit_starts_the_spike_clock(
    pressure_file, monkeypatch, no_docker_cli
):
    # The limit is where danger begins, so a reading at it counts as over.
    pressure_file.write_text("full avg10=60.00 avg60=0.00 avg300=0.00 total=1\n", encoding="utf-8")
    monkeypatch.setattr(psi_watchdog, "time", SimpleNamespace(monotonic=lambda: 100.0))
    wd = MemoryPressureWatchdog("test-container")
    assert wd._sample(None) == 100.0
    assert no_docker_cli == []


def test_avg60_at_the_default_floor_trips_at_once(pressure_file, monkeypatch, no_docker_cli):
    pressure_file.write_text("full avg10=0.00 avg60=25.00 avg300=0.00 total=1\n", encoding="utf-8")
    monkeypatch.setattr(MemoryPressureWatchdog, "_kill", lambda self: True)
    wd = MemoryPressureWatchdog("test-container")
    assert wd._sample(None) is None
    assert wd.tripped is True


def test_the_spike_rule_trips_once_the_hold_reaches_its_duration(pressure_file, monkeypatch):
    pressure_file.write_text("full avg10=75.00 avg60=0.00 avg300=0.00 total=1\n", encoding="utf-8")
    monkeypatch.setattr(psi_watchdog, "time", SimpleNamespace(monotonic=lambda: 105.0))
    monkeypatch.setattr(MemoryPressureWatchdog, "_kill", lambda self: True)
    wd = MemoryPressureWatchdog("test-container", trip_duration_s=5.0)
    assert wd._sample(100.0) == 100.0
    assert wd.tripped is True


def test_the_sustained_rule_reports_avg60_over_its_minute(pressure_file, monkeypatch):
    pressure_file.write_text("full avg10=10.00 avg60=30.00 avg300=0.00 total=1\n", encoding="utf-8")
    monkeypatch.setattr(MemoryPressureWatchdog, "_kill", lambda self: True)
    seen = []
    wd = MemoryPressureWatchdog("test-container", on_trip=lambda *report: seen.append(report))
    wd._sample(None)
    assert seen == [(psi_watchdog.TRIP_REASON_SUSTAINED, 30.0, 60.0)]


def test_the_cgroup_is_found_from_the_container_id_and_probed(tmp_path, monkeypatch):
    procs = tmp_path / "docker" / "abc123" / "cgroup.procs"
    procs.parent.mkdir(parents=True)
    procs.write_text("4242\n", encoding="utf-8")
    monkeypatch.setattr(
        psi_watchdog,
        "CGROUP_PROCS_CANDIDATES",
        (str(tmp_path / "missing-{id}"), str(tmp_path / "docker" / "{id}" / "cgroup.procs")),
    )
    calls = []

    def run(cmd, **kwargs):
        calls.append(cmd)
        return subprocess.CompletedProcess(cmd, 0, stdout="abc123\n", stderr="")

    monkeypatch.setattr(psi_watchdog.subprocess, "run", run)
    monkeypatch.setattr(psi_watchdog.os, "kill", _eperm)
    wd = MemoryPressureWatchdog("test-container")
    wd._ensure_cgroup_resolved()
    assert calls == [["docker", "inspect", "--format", "{{.Id}}", "test-container"]]
    assert wd._container_id == "abc123"
    assert wd._cgroup_procs == str(procs)
    assert wd._direct_kill_ok is False
    # Resolved once: later healthy samples do not fork again.
    wd._ensure_cgroup_resolved()
    assert len(calls) == 1


@pytest.mark.parametrize(
    "outcome",
    [
        OSError("docker not installed"),
        subprocess.TimeoutExpired(["docker"], 10),
        subprocess.CompletedProcess([], 0, stdout="  \n", stderr=""),
    ],
)
def test_an_inspect_that_names_no_container_leaves_the_cgroup_unknown(monkeypatch, outcome):
    def run(cmd, **kwargs):
        if isinstance(outcome, BaseException):
            raise outcome
        return outcome

    monkeypatch.setattr(psi_watchdog.subprocess, "run", run)
    wd = MemoryPressureWatchdog("test-container")
    wd._ensure_cgroup_resolved()
    assert wd._cgroup_procs is None and wd._container_id is None
    assert wd._resolve_attempts == 1


def test_an_id_with_no_known_cgroup_layout_is_kept_for_the_socket(tmp_path, monkeypatch):
    monkeypatch.setattr(psi_watchdog, "CGROUP_PROCS_CANDIDATES", (str(tmp_path / "{id}"),))
    monkeypatch.setattr(
        psi_watchdog.subprocess,
        "run",
        lambda cmd, **kwargs: subprocess.CompletedProcess(cmd, 0, stdout="abc123\n", stderr=""),
    )
    wd = MemoryPressureWatchdog("test-container")
    wd._ensure_cgroup_resolved()
    assert wd._container_id == "abc123"
    assert wd._cgroup_procs is None
    assert wd._direct_kill_ok is None


@pytest.mark.parametrize(
    "layout",
    [
        "/sys/fs/cgroup/system.slice/docker-abc123.scope/cgroup.procs",  # v2, systemd driver
        "/sys/fs/cgroup/docker/abc123/cgroup.procs",  # v2, cgroupfs driver
        "/sys/fs/cgroup/memory/docker/abc123/cgroup.procs",  # v1
    ],
)
def test_each_known_cgroup_layout_is_found(monkeypatch, layout):
    exists = psi_watchdog.pathlib.Path.exists
    monkeypatch.setattr(
        psi_watchdog.pathlib.Path,
        "exists",
        lambda self: (
            self.as_posix() == layout
            if self.as_posix().startswith("/sys/fs/cgroup/")
            else exists(self)
        ),
    )
    monkeypatch.setattr(
        psi_watchdog.subprocess,
        "run",
        lambda cmd, **kwargs: subprocess.CompletedProcess(cmd, 0, stdout="abc123\n", stderr=""),
    )
    monkeypatch.setattr(MemoryPressureWatchdog, "_read_cgroup_pids", lambda self: [])
    wd = MemoryPressureWatchdog("test-container")
    wd._ensure_cgroup_resolved()
    assert wd._cgroup_procs == layout


def test_a_failed_inspect_is_not_read_as_an_id(monkeypatch):
    # Whatever a failing `docker inspect` printed, it is not the container's ID.
    monkeypatch.setattr(
        psi_watchdog.subprocess,
        "run",
        lambda cmd, **kwargs: subprocess.CompletedProcess(
            cmd, 1, stdout="[]\n", stderr="Error: No such object: test-container\n"
        ),
    )
    wd = MemoryPressureWatchdog("test-container")
    wd._ensure_cgroup_resolved()
    assert wd._container_id is None and wd._cgroup_procs is None


def test_the_probe_skips_a_pid_that_has_exited(monkeypatch):
    probed = []

    def kill(pid, sig):
        probed.append(pid)
        if pid == 1:
            raise ProcessLookupError(3, "No such process")

    monkeypatch.setattr(psi_watchdog.os, "kill", kill)
    wd = MemoryPressureWatchdog("test-container")
    wd._probe_direct_kill([1, 2])
    assert probed == [1, 2]
    assert wd._direct_kill_ok is True
    # Every PID gone: the question stays open rather than being answered either way.
    monkeypatch.setattr(psi_watchdog.os, "kill", _gone)
    wd._direct_kill_ok = None
    wd._probe_direct_kill([1, 2])
    assert wd._direct_kill_ok is None


def test_an_unknown_or_unreadable_cgroup_lists_no_pids(tmp_path):
    wd = MemoryPressureWatchdog("test-container")
    assert wd._read_cgroup_pids() == []
    wd._cgroup_procs = str(tmp_path / "gone" / "cgroup.procs")
    assert wd._read_cgroup_pids() == []
    procs = tmp_path / "cgroup.procs"
    procs.write_text("4242\nnot-a-pid\n4243\n", encoding="utf-8")
    wd._cgroup_procs = str(procs)
    assert wd._read_cgroup_pids() == [4242, 4243]


def test_a_cgroup_file_that_does_not_decode_lists_no_pids(monkeypatch):
    class Undecodable(io.StringIO):
        def read(self, *args):
            raise UnicodeDecodeError("utf-8", b"\xff", 0, 1, "invalid start byte")

    monkeypatch.setattr(psi_watchdog.pathlib.Path, "open", lambda *args, **kwargs: Undecodable())
    wd = MemoryPressureWatchdog("test-container")
    wd._cgroup_procs = "/sys/fs/cgroup/docker/abc123/cgroup.procs"
    assert wd._read_cgroup_pids() == []


def test_permission_lost_mid_kill_falls_through_to_the_socket(tmp_path, monkeypatch, no_docker_cli):
    procs = tmp_path / "cgroup.procs"
    procs.write_text("4242\n4243\n", encoding="utf-8")
    signalled = []

    def kill(pid, sig):
        if pid == 4243:
            raise PermissionError(1, "Operation not permitted")
        signalled.append(pid)

    monkeypatch.setattr(psi_watchdog.os, "kill", kill)
    monkeypatch.setattr(MemoryPressureWatchdog, "_kill_via_docker_socket", lambda self: True)
    wd = MemoryPressureWatchdog("test-container")
    wd._container_id = "abc123"
    wd._cgroup_procs = str(procs)
    wd._direct_kill_ok = True
    # One PID signalled is not the container killed: the rest of it still holds memory.
    assert wd._kill() is True
    assert signalled == [4242]
    assert wd._direct_kill_ok is False
    assert no_docker_cli == []


def test_pids_that_are_all_gone_are_not_a_kill(tmp_path, monkeypatch, no_docker_cli):
    procs = tmp_path / "cgroup.procs"
    procs.write_text("4242\n", encoding="utf-8")
    monkeypatch.setattr(psi_watchdog.os, "kill", _gone)
    monkeypatch.setattr(MemoryPressureWatchdog, "_kill_via_docker_socket", lambda self: False)
    wd = MemoryPressureWatchdog("test-container")
    wd._container_id = "abc123"
    wd._cgroup_procs = str(procs)
    wd._direct_kill_ok = True
    assert wd._kill() is False
    assert no_docker_cli == [["docker", "kill", "abc123"]]


def test_a_pid_gone_mid_kill_does_not_spare_the_rest(tmp_path, monkeypatch, no_docker_cli):
    procs = tmp_path / "cgroup.procs"
    procs.write_text("4242\n4243\n", encoding="utf-8")
    signalled = []

    def kill(pid, sig):
        if pid == 4242:
            raise ProcessLookupError(3, "No such process")
        signalled.append(pid)

    monkeypatch.setattr(psi_watchdog.os, "kill", kill)
    monkeypatch.setattr(MemoryPressureWatchdog, "_docker_api", lambda self, action, body=b"": True)
    wd = MemoryPressureWatchdog("test-container")
    wd._container_id = "abc123"
    wd._cgroup_procs = str(procs)
    wd._direct_kill_ok = True
    assert wd._kill() is True
    assert signalled == [4243]


@pytest.mark.parametrize("probed", [False, None])
def test_no_pid_is_signalled_without_a_probe_that_allowed_it(tmp_path, monkeypatch, probed):
    # The probe said no, or never got an answer: the socket kills the container, not kill(2).
    procs = tmp_path / "cgroup.procs"
    procs.write_text("4242\n", encoding="utf-8")
    signalled = []
    monkeypatch.setattr(psi_watchdog.os, "kill", lambda pid, sig: signalled.append(pid))
    monkeypatch.setattr(MemoryPressureWatchdog, "_docker_api", lambda self, action, body=b"": True)
    wd = MemoryPressureWatchdog("test-container")
    wd._container_id = "abc123"
    wd._cgroup_procs = str(procs)
    wd._direct_kill_ok = probed
    assert wd._kill() is True
    assert signalled == []


def test_a_docker_cli_that_cannot_run_is_not_a_kill(monkeypatch):
    def run(cmd, **kwargs):
        raise FileNotFoundError("docker")

    monkeypatch.setattr(psi_watchdog.subprocess, "Popen", run)
    monkeypatch.setattr(MemoryPressureWatchdog, "_kill_via_docker_socket", lambda self: False)
    monkeypatch.setattr(MemoryPressureWatchdog, "_look_up", lambda self, container: None)
    assert MemoryPressureWatchdog("test-container")._kill() is False


def test_a_raising_on_trip_does_not_undo_the_kill(monkeypatch):
    monkeypatch.setattr(MemoryPressureWatchdog, "_kill", lambda self: True)

    def on_trip(reason, pressure, held_for_s):
        raise RuntimeError("the caller's report failed")

    wd = MemoryPressureWatchdog("test-container", on_trip=on_trip)
    wd._trip(psi_watchdog.TRIP_REASON_SUSTAINED, 30.0, 60.0)
    assert wd.tripped is True and wd.killed is True


def test_a_failed_kill_tells_the_operator_to_kill_it_by_hand(monkeypatch, capsys):
    monkeypatch.setattr(MemoryPressureWatchdog, "_kill", lambda self: False)
    wd = MemoryPressureWatchdog("test-container")
    wd._trip(psi_watchdog.TRIP_REASON_SPIKE, 75.0, 4.0)
    out = capsys.readouterr().out
    assert wd.tripped is True and wd.killed is False
    assert "every path to kill 'test-container' failed" in out
    assert "docker kill test-container" in out


def test_a_remote_docker_host_is_not_the_socket_path(monkeypatch, fake_socket):
    # Nor is it a reason to fall back to the local socket, which names some other dockerd.
    monkeypatch.setenv("DOCKER_HOST", "tcp://127.0.0.1:2375")
    assert MemoryPressureWatchdog("test-container")._kill_via_docker_socket() is False
    assert fake_socket == []


@pytest.fixture
def docker_socket(monkeypatch):
    """A unix socket under a short tmp path, named by DOCKER_HOST; never the real dockerd's."""
    directory = tempfile.mkdtemp(prefix="psi-")
    path = str(Path(directory) / "docker.sock")
    monkeypatch.setenv("DOCKER_HOST", f"unix://{path}")
    yield path
    shutil.rmtree(directory, ignore_errors=True)


def _serve_once(path, reply):
    """Answers one request on `path` with `reply`; returns the thread and what it received."""
    server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    server.bind(path)
    server.listen(1)
    received = []

    def answer():
        with server:
            conn, _ = server.accept()
            with conn:
                received.append(conn.recv(4096))
                conn.sendall(reply)

    thread = threading.Thread(target=answer, name="fake-dockerd", daemon=True)
    thread.start()
    return thread, received


@pytest.mark.skipif(
    not hasattr(socket, "AF_UNIX"),
    reason="Linux dockerd AF_UNIX socket listener is unavailable on Windows",
)
@pytest.mark.parametrize(
    ("reply", "killed"),
    [
        (b"HTTP/1.1 204 No Content\r\n\r\n", True),
        # Already exited: not this watchdog's failure, but not a kill either.
        (b"HTTP/1.1 404 Not Found\r\n\r\n", False),
        # An interim answer is not dockerd saying the kill was done.
        (b"HTTP/1.1 101 Switching Protocols\r\n\r\n", False),
        (b"garbage", False),
    ],
)
def test_the_socket_kill_posts_sigkill_for_the_container_id(docker_socket, reply, killed):
    thread, received = _serve_once(docker_socket, reply)
    wd = MemoryPressureWatchdog("test-container")
    wd._container_id = "abc123"
    assert wd._kill_via_docker_socket() is killed
    thread.join(timeout=5)
    assert received[0].startswith(b"POST /containers/abc123/kill?signal=SIGKILL HTTP/1.1\r\n")


def test_no_listener_on_the_socket_is_not_a_kill(docker_socket):
    assert MemoryPressureWatchdog("test-container")._kill_via_docker_socket() is False


@pytest.fixture
def fake_socket(monkeypatch):
    """Stands in for the socket module, so the default path can be named without reaching it."""
    log = []

    class Conn:
        def __enter__(self):
            return self

        def __exit__(self, *exc):
            return False

        def settimeout(self, seconds):
            log.append(("timeout", seconds))

        def connect(self, path):
            log.append(("connect", path))

        def sendall(self, data):
            log.append(("send", data))

        def recv(self, size):
            return b"HTTP/1.1 204 No Content\r\n\r\n"

    monkeypatch.setattr(
        psi_watchdog,
        "socket",
        SimpleNamespace(
            AF_UNIX=getattr(socket, "AF_UNIX", 1),
            SOCK_STREAM=socket.SOCK_STREAM,
            timeout=socket.timeout,
            socket=lambda *args: Conn(),
        ),
    )
    return log


def test_without_docker_host_the_kill_goes_to_dockerds_socket_with_a_timeout(
    monkeypatch, fake_socket
):
    # A stalled dockerd must not hold the watchdog forever.
    monkeypatch.delenv("DOCKER_HOST", raising=False)
    assert MemoryPressureWatchdog("test-container")._kill_via_docker_socket() is True
    (limit, seconds), connected = fake_socket[:2]
    assert limit == "timeout" and 0 < seconds <= psi_watchdog.DOCKER_REQUEST_LIMIT_S
    assert connected == ("connect", "/var/run/docker.sock")


def _killed_directly(tmp_path, monkeypatch):
    """A root watchdog whose direct SIGKILL reaches every PID of the container."""
    procs = tmp_path / "cgroup.procs"
    procs.write_text("4242\n", encoding="utf-8")
    monkeypatch.setattr(psi_watchdog.os, "kill", lambda pid, sig: None)
    wd = MemoryPressureWatchdog("test-container")
    wd._cgroup_procs = str(procs)
    wd._direct_kill_ok = True
    wd._container_id = "abc123"
    return wd


@pytest.mark.skipif(
    not hasattr(socket, "AF_UNIX"),
    reason="Linux dockerd AF_UNIX socket listener is unavailable on Windows",
)
def test_a_direct_kill_turns_off_the_restart_policy_over_the_socket(
    tmp_path, monkeypatch, docker_socket, no_docker_cli
):
    # dockerd saw the PIDs die, not a stop: `--restart unless-stopped` would bring the container
    # back and reload the model on the host that just ran out of memory.
    thread, received = _serve_once(docker_socket, b"HTTP/1.1 200 OK\r\n\r\n")
    assert _killed_directly(tmp_path, monkeypatch)._kill() is True
    thread.join(timeout=5)
    head, _, body = received[0].partition(b"\r\n\r\n")
    assert head.startswith(b"POST /containers/abc123/update HTTP/1.1\r\n")
    assert body == b'{"RestartPolicy": {"Name": "no"}}'
    # dockerd reads exactly Content-Length bytes of JSON; without them the update is refused.
    assert b"\r\nContent-Type: application/json\r\n" in head
    assert b"\r\nContent-Length: %d\r\n" % len(body) in head
    assert no_docker_cli == []


def test_a_direct_kill_is_written_down_where_the_update_record_starts_the_containers(
    tmp_path, monkeypatch, docker_socket, no_docker_cli
):
    """There every policy is off, so only this line keeps the model down (#1566)."""
    monkeypatch.setattr(container_restart, "STATE", tmp_path)
    stops = tmp_path / container_restart.STOPPED
    stops.write_text("dreamference-stt 2026-12-24T01:00:00Z\n")
    assert _killed_directly(tmp_path, monkeypatch)._kill() is True
    before, line = stops.read_text().splitlines()
    assert before == "dreamference-stt 2026-12-24T01:00:00Z"
    assert re.fullmatch(r"test-container \d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ", line)


def test_without_the_socket_the_restart_policy_goes_through_the_cli(
    tmp_path, monkeypatch, docker_socket, no_docker_cli
):
    monkeypatch.setattr(psi_watchdog, "RESTART_POLICY_PAUSES_S", ())  # The first try alone.
    assert _killed_directly(tmp_path, monkeypatch)._kill() is True
    assert no_docker_cli == [["docker", "update", "--restart=no", "abc123"]]


def test_sampling_goes_on_while_docker_does_not_answer(monkeypatch):
    """Bug #1678: the question that finds the cgroup must not hold up the pressure samples."""
    asked, answer, samples, questions = threading.Event(), threading.Event(), [], []

    def run(argv, **kwargs):
        questions.append(argv)
        asked.set()
        answer.wait(10)
        raise subprocess.TimeoutExpired(argv, kwargs["timeout"])

    def read():
        samples.append(None)
        return (0.0, 0.0)

    monkeypatch.setattr(psi_watchdog.subprocess, "run", run)
    monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", read)
    watchdog = psi_watchdog.MemoryPressureWatchdog("c1", sample_interval_s=0.01)
    try:
        assert watchdog.start()
        assert asked.wait(5)
        seen = len(samples)
        deadline = time.monotonic() + 3
        while len(samples) < seen + 20 and time.monotonic() < deadline:
            time.sleep(0.01)

        assert len(samples) >= seen + 20
        assert len(questions) == 1  # One question at a time.
    finally:
        answer.set()
        watchdog.stop()


# One trip, one container (bug #3999)


class Dockerd:
    """A container service of two containers: its socket, its command and the name that moves.

    The kill over the socket is never answered and `docker kill` fails, so that a trip goes through
    every step: the request, the command and the question whether the container has stopped.
    """

    def __init__(self, path):
        self.names = {"model": "guarded"}
        self.asked = []  # (what, the container it reached), in order
        self.addressed = []  # The word each of them was asked with
        self.mute = False  # No question gets an answer over the socket.
        self.at_request = lambda: None  # Called once a kill request is in.
        self.at_command = lambda: None
        self.inspecting, self.answer = threading.Event(), threading.Event()
        self._over = threading.Event()
        self._server = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self._server.bind(path)
        self._server.listen(8)
        threading.Thread(target=self._accept, name="fake-dockerd", daemon=True).start()

    def close(self):
        self._over.set()
        self.answer.set()
        self._server.close()

    def _reach(self, what, word):
        container = self.names.get(word, word)
        self.asked.append((what, container))
        self.addressed.append(word)
        return container

    def _accept(self):
        while True:
            try:
                conn, _ = self._server.accept()
            except OSError:
                return
            threading.Thread(target=self._serve, args=(conn,), daemon=True).start()

    def _serve(self, conn):
        with conn:
            method, path, _ = conn.recv(4096).decode().split(" ", 2)
            _, _, word, action = path.split("/", 3)
            if method == "GET":
                if self.mute:
                    self._over.wait(10)
                    return
                container = self.names.get(word, word)
                name = next((n for n, c in self.names.items() if c == container), "renamed")
                body = json.dumps({"Id": container, "Name": f"/{name}", "Pad": "x" * 9000}).encode()
                conn.sendall(b"HTTP/1.0 200 OK\r\n\r\n" + body[:20])
                conn.sendall(body[20:])  # An answer comes in more than one piece.
            elif action.startswith("kill"):
                self._reach("request", word)
                self.at_request()
                self._over.wait(10)
            else:
                self._reach("policy", word)
                conn.sendall(b"HTTP/1.0 200 OK\r\n\r\n")

    def run(self, argv, **kwargs):
        """`docker inspect`: the ID, as it was when asked and held back; or whether it runs."""
        if "{{.Id}}" in argv:
            container = self.names[argv[-1]]
            self.inspecting.set()
            self.answer.wait(10)
            return subprocess.CompletedProcess(argv, 0, stdout=f"{container}\n")
        self._reach("question", argv[-1])
        return subprocess.CompletedProcess(argv, 0, stdout="false\n")

    def popen(self, argv, **kwargs):
        """`docker kill`, which fails."""
        self._reach("command", argv[-1])
        self.at_command()
        return SimpleNamespace(wait=lambda timeout: 1)


@pytest.fixture
def dockerd(docker_socket, monkeypatch, tmp_path):
    if not hasattr(socket, "AF_UNIX"):
        pytest.skip("Linux dockerd AF_UNIX socket listener is unavailable on Windows")
    service = Dockerd(docker_socket)
    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setattr(psi_watchdog, "which", lambda command: None)
    monkeypatch.setattr(psi_watchdog, "DOCKER_REQUEST_LIMIT_S", 1.0)
    monkeypatch.setattr(psi_watchdog, "IDENTITY_LIMIT_S", 0.5, raising=False)
    monkeypatch.setattr(psi_watchdog.subprocess, "run", service.run)
    monkeypatch.setattr(psi_watchdog.subprocess, "Popen", service.popen)
    monkeypatch.setattr(psi_watchdog, "CGROUP_PROCS_CANDIDATES", (str(tmp_path / "{id}.procs"),))
    yield service
    service.close()


def _tripped(monkeypatch, dockerd, before_trip=lambda: None):
    """A real watchdog, taken through one trip that begins while its ID question is held back."""
    pressure = threading.Event()
    monkeypatch.setattr(
        psi_watchdog,
        "read_memory_pressure_full",
        lambda: (0.0, 27.0) if pressure.is_set() else (0.0, 0.0),
    )
    watchdog = MemoryPressureWatchdog("model", sample_interval_s=0.01)
    assert watchdog.start()
    assert dockerd.inspecting.wait(5)
    before_trip()
    pressure.set()
    watchdog._thread.join(timeout=15)
    assert not watchdog._thread.is_alive()
    return watchdog


def _records(tmp_path, capsys):
    """The two lasting records, once the line about the name has had its time."""
    log = tmp_path / ".local/state/ragon/psi-trips.log"
    deadline, out = time.monotonic() + 5, ""
    while time.monotonic() < deadline:
        out += capsys.readouterr().out
        if "stands for" in out and "stands for" in log.read_text():
            break
        time.sleep(0.02)
    return log.read_text(), out


@pytest.mark.parametrize("arrives", ["at the request", "at the command", "after the trip"])
def test_a_trip_stays_with_one_container_while_its_id_arrives_late(
    monkeypatch, dockerd, tmp_path, capsys, arrives
):
    """Bug #3999: the ID was still being looked up, and the name went to another container."""

    def at_request():
        dockerd.names["model"] = "replacement"
        if arrives == "at the request":
            dockerd.answer.set()
            time.sleep(0.2)  # The watchdog takes it while it waits for its reply.

    def at_command():
        if arrives == "at the command":
            dockerd.answer.set()
            time.sleep(0.2)

    dockerd.at_request, dockerd.at_command = at_request, at_command
    watchdog = _tripped(monkeypatch, dockerd)

    guarded = [(what, "guarded") for what in ("request", "command", "question")]
    assert dockerd.asked == guarded
    assert watchdog.killed
    log, out = _records(tmp_path, capsys)
    for record in (log, out):
        assert record.count("memory stalled 27%") == 1
        assert "'model' now stands for another container (replacement)" in record
        assert "only guarded was acted on" in record


def test_an_id_from_before_the_name_moved_does_not_split_the_trip(
    monkeypatch, dockerd, tmp_path, capsys
):
    # The name moved while the first question was out, so its late answer is not the container
    # that the trip has begun with. The record names both.
    def move():
        dockerd.names["model"] = "replacement"

    dockerd.at_request = lambda: (dockerd.answer.set(), time.sleep(0.2))
    _tripped(monkeypatch, dockerd, before_trip=move)

    assert {container for _, container in dockerd.asked} == {"replacement"}
    assert [what for what, _ in dockerd.asked] == ["request", "command", "question"]
    for record in _records(tmp_path, capsys):
        assert "'model' now stands for another container" not in record
        assert "'model' earlier stood for another container (guarded)" in record


@pytest.mark.parametrize("listening", [True, False], ids=["silent", "no socket"])
def test_without_any_id_one_action_goes_by_name_and_nothing_after_it(
    monkeypatch, dockerd, listening
):
    # Nothing says which container the name was, so a second call by name could reach another one.
    # The one action is the request, which needs no fork, wherever it can be sent.
    def move():
        dockerd.names["model"] = "replacement"
        dockerd.answer.set()
        time.sleep(0.2)

    dockerd.mute = True
    dockerd.at_request = dockerd.at_command = move
    if not listening:
        monkeypatch.setenv("DOCKER_HOST", "unix:///nobody/listens/here")
    watchdog = _tripped(monkeypatch, dockerd)
    assert dockerd.asked == [("request" if listening else "command", "guarded")]
    assert dockerd.addressed == ["model"]
    assert not watchdog.killed  # No answer or a failure, and nobody else can say.


def test_the_file_says_that_the_name_moved_also_without_report_threads(
    monkeypatch, dockerd, tmp_path
):
    start = UnwaitedThread.start

    def limited(thread):
        if thread.name == "psi-report":
            raise RuntimeError("can't start new thread")
        start(thread)

    monkeypatch.setattr(UnwaitedThread, "start", limited)
    dockerd.at_request = lambda: dockerd.names.update(model="replacement")
    _tripped(monkeypatch, dockerd)
    lines = (tmp_path / ".local/state/ragon/psi-trips.log").read_text().splitlines()
    assert len(lines) == 2 and "memory stalled 27%" in lines[0]
    assert "'model' now stands for another container (replacement)" in lines[1]


@pytest.mark.parametrize("moved", [False, True], ids=["same name", "name moved"])
def test_a_direct_kill_keeps_down_the_guarded_container_only(
    monkeypatch, dockerd, tmp_path, capsys, moved
):
    monkeypatch.setattr(container_restart, "STATE", tmp_path)
    stops = tmp_path / container_restart.STOPPED
    stops.write_text("")
    (tmp_path / "guarded.procs").write_text("4242\n")
    signalled = []
    monkeypatch.setattr(psi_watchdog.os, "kill", lambda pid, sig: signalled.append((pid, sig)))
    wd = MemoryPressureWatchdog("model")
    dockerd.answer.set()
    wd._ensure_cgroup_resolved()
    if moved:
        dockerd.names = {"model": "replacement", "model-old": "guarded"}

    wd._trip(psi_watchdog.TRIP_REASON_SUSTAINED, 27.0, 60.0)

    assert wd.killed and signalled[-1][0] == 4242
    assert dockerd.asked == [("policy", "guarded")]
    # The service that starts the containers goes by this name, and the replacement may start.
    assert stops.read_text().split()[0] == ("model-old" if moved else "model")
    if moved:
        for record in _records(tmp_path, capsys):
            assert "'model' now stands for another container (replacement)" in record
