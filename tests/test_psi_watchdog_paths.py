"""The PSI watchdog's reading, cgroup resolution and kill paths, driven one method at a time.

None of these start the watchdog's thread: each calls the method under test directly, with the
kernel files, `docker`, `os.kill` and Docker's socket replaced by stand-ins under tmp.
"""

import io
import json
import os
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
from psi_threads import write_record

from dreamference.config import container_restart
from dreamference.vllm_server import psi_watchdog
from dreamference.vllm_server.psi_watchdog import MemoryPressureWatchdog
from dreamference.vllm_server.unwaited_thread import UnwaitedThread
from tests.simulated_cgroup import SimulatedCgroup

FULL_ID = "0c" * 32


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


def _resolve(monkeypatch, watchdog):
    """Two healthy readings, with Docker's answer to the first one, if it was asked, before the second."""
    with monkeypatch.context() as patch:
        patch.setattr(psi_watchdog, "read_memory_pressure_full", lambda: (0.0, 0.0))
        watchdog._sample(None)
        if watchdog._resolver is not None:
            watchdog._resolver.join(5)
        watchdog._sample(None)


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
    monkeypatch.setattr(MemoryPressureWatchdog, "_look_up", lambda self, container: None)
    wd = MemoryPressureWatchdog("test-container")
    wd._container_id = "abc123"
    assert wd._sample(None) is None
    assert wd.tripped is True


def test_the_spike_rule_trips_once_the_hold_reaches_its_duration(pressure_file, monkeypatch):
    pressure_file.write_text("full avg10=75.00 avg60=0.00 avg300=0.00 total=1\n", encoding="utf-8")
    monkeypatch.setattr(psi_watchdog, "time", SimpleNamespace(monotonic=lambda: 105.0))
    monkeypatch.setattr(MemoryPressureWatchdog, "_kill", lambda self: True)
    monkeypatch.setattr(MemoryPressureWatchdog, "_look_up", lambda self, container: None)
    wd = MemoryPressureWatchdog("test-container", trip_duration_s=5.0)
    wd._container_id = "abc123"
    assert wd._sample(100.0) == 100.0
    assert wd.tripped is True


def test_the_sustained_rule_reports_avg60_over_its_minute(pressure_file, monkeypatch):
    pressure_file.write_text("full avg10=10.00 avg60=30.00 avg300=0.00 total=1\n", encoding="utf-8")
    monkeypatch.setattr(MemoryPressureWatchdog, "_kill", lambda self: True)
    monkeypatch.setattr(MemoryPressureWatchdog, "_look_up", lambda self, container: None)
    seen = []
    wd = MemoryPressureWatchdog("test-container", on_trip=lambda *report: seen.append(report))
    wd._container_id = "abc123"
    wd._sample(None)
    assert seen == [(psi_watchdog.TRIP_REASON_SUSTAINED, 30.0, 60.0)]


def test_the_cgroup_is_found_from_the_container_id_and_probed(tmp_path, monkeypatch):
    procs = tmp_path / "docker" / FULL_ID / "cgroup.procs"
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
        return subprocess.CompletedProcess(cmd, 0, stdout=f"{FULL_ID}\n", stderr="")

    monkeypatch.setattr(psi_watchdog.subprocess, "run", run)
    monkeypatch.setattr(psi_watchdog.os, "kill", _eperm)
    write_record(FULL_ID, "test-container")
    wd = MemoryPressureWatchdog("test-container")
    _resolve(monkeypatch, wd)
    assert calls == [
        ["docker", "inspect", "--type=container", "--format", "{{.Id}}", "test-container"]
    ]
    assert wd._container_id == FULL_ID
    assert wd._cgroup_procs == str(procs)
    assert wd._direct_kill_ok is False
    # The name was compared once: later healthy samples do not fork again.
    _resolve(monkeypatch, wd)
    assert len(calls) == 1


@pytest.mark.parametrize(
    "outcome",
    [
        OSError("docker not installed"),
        subprocess.TimeoutExpired(["docker"], 10),
        subprocess.CompletedProcess([], 0, stdout="  \n", stderr=""),
        # Not a full container ID: Docker could take it for a name or for another container.
        subprocess.CompletedProcess([], 0, stdout="9a9a9a9a9a9a\n", stderr=""),
        subprocess.CompletedProcess([], 0, stdout=f"sha256:{'9a' * 32}\n", stderr=""),
    ],
)
def test_an_inspect_that_names_no_container_is_asked_again(monkeypatch, outcome):
    def run(cmd, **kwargs):
        if isinstance(outcome, BaseException):
            raise outcome
        return outcome

    monkeypatch.setattr(psi_watchdog.subprocess, "run", run)
    wd = MemoryPressureWatchdog("test-container")
    _resolve(monkeypatch, wd)
    assert wd._cgroup_procs is None and wd._container_id is None
    assert wd._resolve_attempts == 2  # Asked again with the next healthy reading.


def test_an_id_with_no_known_cgroup_layout_is_kept_for_the_socket(tmp_path, monkeypatch):
    monkeypatch.setattr(psi_watchdog, "CGROUP_PROCS_CANDIDATES", (str(tmp_path / "{id}"),))
    write_record(FULL_ID, "test-container")
    monkeypatch.setattr(
        psi_watchdog.subprocess,
        "run",
        lambda cmd, **kwargs: subprocess.CompletedProcess(cmd, 0, stdout=f"{FULL_ID}\n", stderr=""),
    )
    wd = MemoryPressureWatchdog("test-container")
    _resolve(monkeypatch, wd)
    assert wd._container_id == FULL_ID
    assert wd._cgroup_procs is None
    assert wd._direct_kill_ok is None


@pytest.mark.parametrize(
    "layout",
    [
        "/sys/fs/cgroup/system.slice/docker-{id}.scope/cgroup.procs",  # v2, systemd driver
        "/sys/fs/cgroup/docker/{id}/cgroup.procs",  # v2, cgroupfs driver
        "/sys/fs/cgroup/memory/docker/{id}/cgroup.procs",  # v1
    ],
)
def test_each_known_cgroup_layout_is_found(monkeypatch, layout):
    layout = layout.format(id=FULL_ID)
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
        lambda cmd, **kwargs: subprocess.CompletedProcess(cmd, 0, stdout=f"{FULL_ID}\n", stderr=""),
    )
    monkeypatch.setattr(MemoryPressureWatchdog, "_read_cgroup_pids", lambda self: [])
    write_record(FULL_ID, "test-container")
    wd = MemoryPressureWatchdog("test-container")
    _resolve(monkeypatch, wd)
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
    _resolve(monkeypatch, wd)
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
    wd = MemoryPressureWatchdog("test-container")
    wd._container_id = "abc123"
    assert wd._kill() is False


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
    assert "no path to kill 'test-container' reported success" in out
    assert "docker kill test-container" in out


def test_a_remote_docker_host_is_not_the_socket_path(monkeypatch, fake_socket):
    # Nor is it a reason to fall back to the local socket, which names some other dockerd.
    monkeypatch.setenv("DOCKER_HOST", "tcp://127.0.0.1:2375")
    wd = MemoryPressureWatchdog("test-container")
    wd._container_id = "abc123"
    assert wd._kill_via_docker_socket() is False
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
    wd = MemoryPressureWatchdog("test-container")
    wd._container_id = "abc123"
    assert wd._kill_via_docker_socket() is False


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
    wd = MemoryPressureWatchdog("test-container")
    wd._container_id = "abc123"
    assert wd._kill_via_docker_socket() is True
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
    monkeypatch.setattr(
        MemoryPressureWatchdog, "_look_up", lambda self, container: (container, "test-container")
    )
    monkeypatch.setattr(psi_watchdog, "RESTART_POLICY_PAUSES_S", ())  # Nobody listens there.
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


# One trip, one container, known from before the pressure (bug #3999)

GUARDED, REPLACEMENT = "9a" * 32, "b7" * 32  # Docker's full IDs: 64 hexadecimal digits.


class Dockerd:
    """A container service of two containers: its socket, its command and the name that moves.

    The kill over the socket is never answered and `docker kill` fails, so that a trip goes through
    every step: the request, the command and the question whether the container has stopped.
    """

    def __init__(self, path):
        self.names = {"model": GUARDED}
        self.asked = []  # (what, the container it reached), in order
        self.addressed = []  # The word each of them was asked with
        self.mute = False  # No question gets an answer over the socket.
        self.missing = False  # Every question over the socket is answered with "no such container".
        self.answers_late = False  # `docker inspect` looks the name up only when it answers.
        self.gone = set()  # Containers that Docker no longer has.
        self.lookups = 0  # Questions over the socket.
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
                self.lookups += 1
                if self.mute:
                    self._over.wait(10)
                    return
                if self.missing:
                    conn.sendall(b"HTTP/1.0 404 Not Found\r\n\r\n{}")
                    return
                container = self.names.get(word, word)
                name = next((n for n, c in self.names.items() if c == container), "renamed")
                body = json.dumps({"Id": container, "Name": f"/{name}", "Pad": "x" * 9000}).encode()
                conn.sendall(b"HTTP/1.0 200 OK\r\n\r\n" + body[:20])
                conn.sendall(body[20:])  # An answer comes in more than one piece.
            elif action.startswith("kill"):
                container = self._reach("request", word)
                if container in self.gone:
                    conn.sendall(b"HTTP/1.1 404 Not Found\r\n\r\n{}")
                    return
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
            if not self.answer.wait(10) or self._over.is_set():
                raise subprocess.TimeoutExpired(argv, kwargs["timeout"])
            container = self.names[argv[-1]] if self.answers_late else container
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


class Pressure:
    """The kernel's readings: the test sets the present one and can wait for the next ones."""

    def __init__(self, monkeypatch):
        self.now = (0.0, 0.0)
        self.watchdog = None
        self._readings = 0
        monkeypatch.setattr(psi_watchdog, "read_memory_pressure_full", self._read)

    def _read(self):
        self._readings += 1
        return self.now

    def go_on(self, readings=10):
        """Waits until the guard has acted on that many readings more, or has ended after a trip."""
        until, deadline = self._readings + readings + 1, time.monotonic() + 10
        while self._readings < until:
            if self.watchdog is not None and not self.watchdog._thread.is_alive():
                return
            assert time.monotonic() < deadline, "the guard has stopped sampling"
            time.sleep(0.005)


@pytest.fixture
def guard(monkeypatch, dockerd):
    """A real guard of `model` on its own thread, with the pressure that it reads."""
    pressure = Pressure(monkeypatch)
    pressure.watchdog = watchdog = MemoryPressureWatchdog("model", sample_interval_s=0.01)
    assert watchdog.start()
    assert dockerd.inspecting.wait(5)
    yield watchdog, pressure
    dockerd.close()
    watchdog.stop()


def _trip(guard):
    watchdog, pressure = guard
    pressure.now = (0.0, 27.0)
    watchdog._thread.join(timeout=15)
    assert not watchdog._thread.is_alive()


def _records(tmp_path, capsys, words="stands for"):
    """The two lasting records, once the line about the name has had its time."""
    deadline, out = time.monotonic() + 5, ""
    while time.monotonic() < deadline:
        out += capsys.readouterr().out
        if words in out and words in _log(tmp_path):
            break
        time.sleep(0.02)
    return _log(tmp_path), out


def _log(tmp_path):
    log = tmp_path / ".local/state/ragon/psi-trips.log"
    return log.read_text() if log.exists() else ""


def _said(tmp_path, count):
    """Gives the threads that write their time; whether the file then has that many refusals."""
    deadline = time.monotonic() + 5
    while _log(tmp_path).count("nothing was stopped") < count and time.monotonic() < deadline:
        time.sleep(0.01)
    return _log(tmp_path).count("nothing was stopped") == count


def _refusals(tmp_path, capsys):
    """Waits for the first refusal in both logs; returns what the journal has."""
    out, deadline = "", time.monotonic() + 5
    while "nothing was stopped" not in out and time.monotonic() < deadline:
        time.sleep(0.01)
        out += capsys.readouterr().out
    _said(tmp_path, 1)
    return out


@pytest.mark.parametrize("moves", ["before the trip", "at the request", "at the command"])
def test_a_trip_stays_with_the_container_that_was_known_before_the_pressure(
    dockerd, guard, tmp_path, capsys, moves
):
    """The name goes to another container; every step still reaches the guarded one by its ID."""

    def move():
        dockerd.names = {"model": REPLACEMENT}

    write_record(GUARDED, "model")
    dockerd.answer.set()
    guard[1].go_on()
    if moves == "before the trip":
        move()
    elif moves == "at the request":
        dockerd.at_request = move
    else:
        dockerd.at_command = move
    _trip(guard)

    assert dockerd.asked == [(what, GUARDED) for what in ("request", "command", "question")]
    assert dockerd.addressed == [GUARDED] * 3
    assert guard[0].killed
    log, out = _records(tmp_path, capsys)
    for record in (log, out):
        assert record.count("memory stalled 27%") == 1
        assert f"'model' now stands for another container ({REPLACEMENT})" in record
        assert f"only {GUARDED} was acted on" in record


@pytest.mark.parametrize("reading", [(0.0, 27.0), (75.0, 0.0), None], ids=["avg60", "avg10", "no"])
@pytest.mark.parametrize("answer", ["the guarded one", "the replacement", "none"])
def test_what_docker_says_about_the_name_is_no_target(
    dockerd, guard, tmp_path, capsys, answer, reading
):
    """Bug #3999: the question is out, the name moves, the pressure comes, then the answer or none.

    Whichever container an answer names, the guard cannot tell whether that is the right one.
    """
    watchdog, pressure = guard
    watchdog.trip_duration_s = 0.02
    dockerd.answers_late = answer == "the replacement"
    dockerd.names = {"model": REPLACEMENT, "model-old": GUARDED}
    pressure.now = reading  # None: nobody can say that the host is healthy.
    pressure.go_on()
    if answer != "none":
        dockerd.answer.set()
        pressure.go_on()
    pressure.now = reading or (0.0, 27.0)
    pressure.go_on()

    assert dockerd.asked == [] and dockerd.lookups == 0
    out = _refusals(tmp_path, capsys)
    pressure.go_on()
    assert dockerd.asked == [] and dockerd.lookups == 0
    assert not watchdog.tripped and not watchdog.kill_failed() and not watchdog.sampler_lost()
    stalled = "memory stalled 75%" if reading == (75.0, 0.0) else "memory stalled 27%"
    for record in (_log(tmp_path), out + capsys.readouterr().out):
        assert record.count("\n") == 1  # One line, however many readings.
        assert stalled in record and "nothing was stopped" in record
        assert "no usable record of the container that the server start made as 'model'" in record
        assert "`docker ps -a --no-trunc`" in record
        assert "ragon-admin server start" not in record


def test_a_name_that_never_comes_back_does_not_make_its_new_holder_the_target(
    dockerd, guard, tmp_path, capsys
):
    """Bug #3999: the name moves for good in a stall. After the recovery Docker answers, in health."""
    watchdog, pressure = guard
    write_record(GUARDED, "model")
    pressure.now = (75.0, 0.0)  # Over the limit, not yet for long enough to trip.
    pressure.go_on()
    dockerd.names = {"model": REPLACEMENT, "model-old": GUARDED}
    pressure.now = (0.0, 0.0)
    dockerd.answers_late = True
    dockerd.answer.set()
    pressure.go_on()
    _trip(guard)

    assert dockerd.asked == [(what, GUARDED) for what in ("request", "command", "question")]
    assert dockerd.addressed == [GUARDED] * 3  # The bystander, which has the name, stays up.
    assert watchdog.killed
    for record in _records(tmp_path, capsys, f"only {GUARDED} was acted on"):
        assert f"only {GUARDED} was acted on" in record


def test_a_healthy_guard_says_once_that_the_name_is_another_containers(
    dockerd, guard, tmp_path, capsys
):
    write_record(GUARDED, "model")
    dockerd.names = {"model": REPLACEMENT, "model-old": GUARDED}
    dockerd.answers_late = True
    guard[1].go_on(3)
    dockerd.answer.set()
    log, out = _records(tmp_path, capsys)
    guard[1].go_on(50)
    log, out = _log(tmp_path), out + capsys.readouterr().out
    for record in (log, out):
        assert record.count("\n") == 1
        assert f"'model' stands for another container ({REPLACEMENT})" in record
        assert f"only {GUARDED} is guarded" in record
    assert dockerd.asked == []


@pytest.mark.parametrize("reading", [(0.0, 27.0), (75.0, 0.0)], ids=["avg60", "avg10"])
def test_a_guard_that_starts_under_pressure_stops_its_container(monkeypatch, dockerd, reading):
    """Bug #4171: as after a kill that failed on every path, when the unit starts the guard again."""
    write_record(GUARDED, "model")
    dockerd.names = {"model": REPLACEMENT}
    pressure = Pressure(monkeypatch)
    pressure.now = reading
    watchdog = MemoryPressureWatchdog("model", sample_interval_s=0.01, trip_duration_s=0.02)
    assert watchdog.start()
    try:
        watchdog._thread.join(timeout=10)
        assert watchdog.tripped and watchdog.killed
        if reading == (0.0, 27.0):
            assert pressure._readings == 2  # start() took one; the first of the sampler trips.
        assert dockerd.addressed == [GUARDED] * 3
        assert not dockerd.inspecting.is_set()  # Nobody was asked who has the name.
    finally:
        watchdog.stop()


@pytest.mark.parametrize("start", ["healthy", "under pressure"])
def test_a_container_made_again_by_hand_is_not_touched(
    monkeypatch, dockerd, tmp_path, capsys, start
):
    """Nobody wrote its ID down. The recorded one is gone, and the logs name both."""
    write_record(GUARDED, "model")
    dockerd.names, dockerd.gone = {"model": REPLACEMENT}, {GUARDED}
    dockerd.answer.set()
    pressure = Pressure(monkeypatch)
    watchdog = MemoryPressureWatchdog("model", sample_interval_s=0.01)
    if start == "under pressure":
        pressure.now = (0.0, 27.0)
    assert watchdog.start()
    if start == "healthy":
        pressure.go_on()
    _trip((watchdog, pressure))

    assert dockerd.addressed and set(dockerd.addressed) == {GUARDED}
    assert watchdog.kill_failed()
    for record in _records(tmp_path, capsys, f"only {GUARDED} was acted on"):
        assert REPLACEMENT in record and GUARDED in record


def test_a_server_of_an_older_version_is_not_guarded_and_the_logs_say_so(
    monkeypatch, dockerd, tmp_path, capsys
):
    """It left no record. In health one line says so, before any pressure, and nothing is stopped."""
    monkeypatch.setattr(psi_watchdog, "RESOLVE_PAUSE_S", 0.01)
    dockerd.answer.set()
    pressure = Pressure(monkeypatch)
    watchdog = MemoryPressureWatchdog("model", sample_interval_s=0.01)
    assert watchdog.start()
    try:
        deadline, out = time.monotonic() + 5, ""
        while not ("is not guarded" in out and _log(tmp_path)) and time.monotonic() < deadline:
            time.sleep(0.01)
            out += capsys.readouterr().out
        pressure.go_on(50)
        out += capsys.readouterr().out
        for record in (_log(tmp_path), out):
            assert record.count("\n") == 1
            assert f"{GUARDED} is not guarded" in record and "older version" in record
            assert "`docker ps -a --no-trunc`" in record
            assert "ragon-admin server start" not in record
        pressure.now = (0.0, 27.0)
        pressure.go_on()
        assert _said(tmp_path, 1)
        assert dockerd.asked == [] and not watchdog.tripped
    finally:
        watchdog.stop()


@pytest.mark.parametrize(
    "fault",
    [
        *("short", "two", "empty", "not text", "link", "folder", "pipe"),
        *("more after the limit", "more after blanks", "far too long", "a blank before"),
        *("open folder", "linked folder", "another owner"),
    ],
)
def test_a_record_that_someone_else_could_have_made_is_no_target(
    monkeypatch, dockerd, guard, tmp_path, fault
):
    watchdog, pressure = guard
    aside = tmp_path / "aside"
    aside.write_text(GUARDED)
    texts = {
        "short": GUARDED[:12],
        "two": f"{GUARDED}\n{GUARDED}",
        "empty": "",
        # Bug #4263: what follows was cut off before the check, and the rest looked like an ID.
        "more after the limit": GUARDED + "\n" * 64 + REPLACEMENT,
        "more after blanks": f"{GUARDED}\n\n",
        "far too long": GUARDED + " " * 1_000_000,
        "a blank before": f" {GUARDED}",
    }
    if fault == "another owner":
        uid = os.getuid()
        monkeypatch.setattr(os, "getuid", lambda: uid + 1)
    if fault == "open folder":
        folder = tmp_path / ".local/state/ragon/containers"
        folder.mkdir(parents=True)
        folder.chmod(0o770)
    if fault == "linked folder":
        elsewhere = tmp_path / "elsewhere"
        elsewhere.mkdir(mode=0o700)
        (tmp_path / ".local/state/ragon").mkdir(parents=True)
        (tmp_path / ".local/state/ragon/containers").symlink_to(elsewhere)
    if fault in ("link", "folder", "pipe", "not text"):
        folder = tmp_path / ".local/state/ragon/containers"
        folder.mkdir(mode=0o700, parents=True)
        record = folder / "model.cid"
        make = {
            "link": lambda: record.symlink_to(aside),
            "folder": record.mkdir,
            "pipe": lambda: os.mkfifo(record),
            "not text": lambda: record.write_bytes(b"\xff" * 64),
        }
        make[fault]()
    else:
        write_record(texts.get(fault, GUARDED), "model")
    pressure.go_on()
    pressure.now = (0.0, 27.0)
    pressure.go_on()

    assert _said(tmp_path, 1)
    assert dockerd.asked == [] and not watchdog.tripped


@pytest.mark.parametrize("end", ["", "\n"], ids=["as Docker writes it", "with a line end"])
def test_a_whole_record_makes_the_target(dockerd, guard, end):
    write_record(GUARDED + end, "model")
    dockerd.answer.set()
    guard[1].go_on()
    _trip(guard)
    assert dockerd.addressed and set(dockerd.addressed) == {GUARDED}


def test_sampling_goes_on_while_the_disk_with_the_record_does_not_answer(
    monkeypatch, dockerd, tmp_path
):
    """Bug #1678 for the second question of the guard: its own file."""
    release, reads = threading.Event(), []

    def stuck(name):
        reads.append(name)
        release.wait(10)
        return GUARDED

    monkeypatch.setattr(psi_watchdog.ContainerRecord, "read", stuck)
    pressure = Pressure(monkeypatch)
    pressure.now = (0.0, 27.0)
    watchdog = MemoryPressureWatchdog("model", sample_interval_s=0.01)
    assert watchdog.start()
    try:
        pressure.go_on(20)
        assert reads == ["model"] and not watchdog.tripped
        release.set()
        watchdog._thread.join(timeout=10)
        assert watchdog.killed and set(dockerd.addressed) == {GUARDED}
    finally:
        release.set()
        watchdog.stop()


@pytest.mark.parametrize("recorded", ["in health", "in the stall"])
def test_a_refused_trip_is_tried_again_once_the_container_is_recorded(
    dockerd, guard, tmp_path, recorded
):
    watchdog, pressure = guard
    for stall in (1, 2):  # Each stall that finds no known container has its own line.
        pressure.now = (0.0, 27.0)
        pressure.go_on()
        assert dockerd.asked == [] and not watchdog.tripped
        assert _said(tmp_path, stall)
        if stall == 1 or recorded == "in health":
            pressure.now = (0.0, 0.0)
            pressure.go_on()
    dockerd.answer.set()
    write_record(GUARDED, "model")
    pressure.go_on()
    _trip(guard)

    assert dockerd.asked == [(what, GUARDED) for what in ("request", "command", "question")]
    assert watchdog.killed


@pytest.mark.parametrize("fault", ["journal blocks", "no thread"])
def test_a_refusal_that_cannot_be_written_does_not_hold_up_the_sampling(
    monkeypatch, dockerd, guard, tmp_path, fault
):
    watchdog, pressure = guard
    release, start = threading.Event(), UnwaitedThread.start
    if fault == "journal blocks":
        stuck = SimpleNamespace(write=lambda line: release.wait(20), flush=lambda: None)
        monkeypatch.setattr(psi_watchdog, "sys", SimpleNamespace(stdout=stuck))
    else:

        def refused(thread):
            raise RuntimeError("can't start new thread")

        monkeypatch.setattr(UnwaitedThread, "start", refused)
    try:
        pressure.now = (0.0, 27.0)
        pressure.go_on(30)
        assert not watchdog.tripped and not watchdog.sampler_lost()
        assert _said(tmp_path, int(fault == "journal blocks"))
        monkeypatch.setattr(UnwaitedThread, "start", start)
        pressure.go_on()
        assert _said(tmp_path, 1)
    finally:
        release.set()


def test_a_kill_without_a_known_container_does_nothing(dockerd):
    dockerd.answer.set()
    assert MemoryPressureWatchdog("model")._kill() is False
    assert dockerd.asked == [] and dockerd.lookups == 0


def test_a_container_that_starts_late_is_still_found(monkeypatch, dockerd):
    """The guard runs before `docker run`; without an ID it cannot act, so it goes on asking."""
    monkeypatch.setattr(psi_watchdog, "RESOLVE_PAUSE_S", 0.3, raising=False)
    questions, exists = [], threading.Event()

    def inspect(argv, **kwargs):
        questions.append(argv)
        found = exists.is_set() and argv[-1] == "model"
        return subprocess.CompletedProcess(argv, not found, stdout=f"{GUARDED}\n" if found else "")

    monkeypatch.setattr(psi_watchdog.subprocess, "run", inspect)
    pressure = Pressure(monkeypatch)
    watchdog = MemoryPressureWatchdog("model", sample_interval_s=0.001)
    assert watchdog.start()
    try:
        pressure.go_on(300)
        asked = len(questions)
        assert 30 <= asked < 60  # First with every reading, then far less often: each one forks.
        assert watchdog._container_id is None
        exists.set()
        write_record(GUARDED, "model")
        deadline = time.monotonic() + 5
        while watchdog._container_id is None and time.monotonic() < deadline:
            time.sleep(0.01)
        assert watchdog._container_id == GUARDED
    finally:
        watchdog.stop()


def test_the_file_says_that_the_name_moved_also_without_report_threads(
    monkeypatch, dockerd, tmp_path
):
    start = UnwaitedThread.start

    def limited(thread):
        if thread.name == "psi-report":
            raise RuntimeError("can't start new thread")
        start(thread)

    monkeypatch.setattr(UnwaitedThread, "start", limited)
    write_record(GUARDED, "model")
    dockerd.answer.set()
    dockerd.at_request = lambda: dockerd.names.update(model=REPLACEMENT)
    pressure = Pressure(monkeypatch)
    watchdog = MemoryPressureWatchdog("model", sample_interval_s=0.01)
    assert watchdog.start()
    pressure.go_on()
    _trip((watchdog, pressure))
    lines = _log(tmp_path).splitlines()
    assert len(lines) == 2 and "memory stalled 27%" in lines[0]
    assert f"'model' now stands for another container ({REPLACEMENT})" in lines[1]


@pytest.fixture
def direct(monkeypatch, dockerd, tmp_path):
    """As `guard`, where the container may be killed directly and stops are written down.

    Returns the guard once it knows its container, and the list of stopped containers.
    """
    monkeypatch.setattr(container_restart, "STATE", tmp_path)
    monkeypatch.setattr(psi_watchdog, "RESTART_POLICY_PAUSES_S", (0.05, 0.05))
    monkeypatch.setattr(psi_watchdog, "IDENTITY_LIMIT_S", 0.2)
    stops = tmp_path / container_restart.STOPPED
    stops.write_text("")
    (tmp_path / f"{GUARDED}.procs").write_text("4242\n")
    monkeypatch.setattr(psi_watchdog.os, "kill", lambda pid, sig: None)
    pressure = Pressure(monkeypatch)
    watchdog = MemoryPressureWatchdog("model", sample_interval_s=0.01)
    write_record(GUARDED, "model")
    dockerd.answer.set()
    assert watchdog.start()
    pressure.go_on()
    yield (watchdog, pressure), stops
    watchdog.stop()


@pytest.mark.parametrize("lookup", ["missing", "silent", "breaks", "another container"])
def test_a_stop_is_not_written_down_while_the_containers_name_is_uncertain(
    monkeypatch, dockerd, direct, tmp_path, capsys, lookup
):
    """Bug #3999: the service that starts containers goes by name, and the name may have moved."""
    guard, stops = direct
    dockerd.missing, dockerd.mute = lookup == "missing", lookup == "silent"
    if lookup == "breaks":

        def broken(self, container):
            raise MemoryError

        monkeypatch.setattr(MemoryPressureWatchdog, "_look_up", broken)
    if lookup == "another container":
        monkeypatch.setattr(
            MemoryPressureWatchdog, "_look_up", lambda self, container: (REPLACEMENT, "model")
        )
    _trip(guard)

    assert guard[0].killed and stops.read_text() == ""
    assert set(dockerd.asked) == {("policy", GUARDED)}
    deadline, out = time.monotonic() + 5, ""
    while time.monotonic() < deadline and not (
        "was not written down" in out and "was not written down" in _log(tmp_path)
    ):
        out += capsys.readouterr().out
        time.sleep(0.02)
    for record in (_log(tmp_path), out):
        assert record.count(f"the stop of {GUARDED} was not written down") == 1
        assert "its present name is not known" in record


def test_a_stop_is_written_down_as_soon_as_docker_says_the_name(dockerd, direct, tmp_path):
    guard, stops = direct
    dockerd.names = {"model": REPLACEMENT, "model-old": GUARDED}
    dockerd.mute, answer = True, threading.Timer(0.3, lambda: setattr(dockerd, "mute", False))
    answer.start()
    _trip(guard)
    answer.join()

    assert guard[0].killed
    assert [line.split()[0] for line in stops.read_text().splitlines()] == ["model-old"]
    assert "was not written down" not in _log(tmp_path)


@pytest.mark.parametrize("moved", [False, True], ids=["same name", "name moved"])
def test_a_direct_kill_keeps_down_the_guarded_container_only(
    dockerd, direct, tmp_path, capsys, moved
):
    guard, stops = direct
    if moved:
        dockerd.names = {"model": REPLACEMENT, "model-old": GUARDED}
    _trip(guard)

    assert guard[0].killed
    assert dockerd.asked == [("policy", GUARDED)]
    # The service that starts the containers goes by this name, and the replacement may start.
    assert [line.split()[0] for line in stops.read_text().splitlines()] == [
        "model-old" if moved else "model"
    ]
    if moved:
        for record in _records(tmp_path, capsys):
            assert f"'model' now stands for another container ({REPLACEMENT})" in record


@pytest.mark.parametrize(
    ("answer", "state"),
    [("true", "is still running"), (None, "is not known"), ("", "is not known")],
    ids=["runs", "no answer", "nothing in it"],
)
def test_the_outcome_says_only_what_docker_said_about_the_container(
    monkeypatch, capsys, no_docker_cli, answer, state
):
    """Bug #3999: a request without an answer may have stopped the container, or not."""
    monkeypatch.setattr(MemoryPressureWatchdog, "_docker_api", lambda self, action, body=b"": None)
    monkeypatch.setattr(MemoryPressureWatchdog, "_ask_docker", staticmethod(lambda *argv: answer))
    monkeypatch.setattr(MemoryPressureWatchdog, "_look_up", lambda self, container: None)
    guard = MemoryPressureWatchdog("model")
    guard._container_id = FULL_ID
    guard._trip("avg60", 27.0, 60.0)
    assert guard.killed is False
    outcome = capsys.readouterr().out.partition("🛑")[2]
    assert state in outcome and f"docker kill {FULL_ID}" in outcome
    assert ("is still running" in outcome) is (answer == "true")


def test_the_outcome_of_a_refused_kill_leaves_the_containers_state_open(
    monkeypatch, capsys, no_docker_cli
):
    monkeypatch.setattr(MemoryPressureWatchdog, "_docker_api", lambda self, action, body=b"": False)
    monkeypatch.setattr(MemoryPressureWatchdog, "_look_up", lambda self, container: None)
    guard = MemoryPressureWatchdog("model")
    guard._container_id = FULL_ID
    guard._trip("avg60", 27.0, 60.0)
    assert "is not known" in capsys.readouterr().out.partition("🛑")[2]


# The stop that needs no Docker


@pytest.fixture
def contained(monkeypatch, tmp_path, no_docker_cli):
    """A guard that has found its container's cgroup, that cgroup, and the requests to Docker."""
    monkeypatch.setattr(
        psi_watchdog, "CGROUP_PROCS_CANDIDATES", (str(tmp_path / "{id}" / "cgroup.procs"),)
    )
    monkeypatch.setattr(psi_watchdog, "CGROUP_EMPTY_LIMIT_S", 0.2, raising=False)
    monkeypatch.setattr(psi_watchdog, "RESTART_POLICY_PAUSES_S", ())
    cgroup = SimulatedCgroup(monkeypatch, tmp_path / FULL_ID)
    asked = []
    monkeypatch.setattr(
        MemoryPressureWatchdog,
        "_docker_api",
        lambda self, action, body=b"": asked.append((action.split("?")[0], self._target())) or True,
    )
    guard = MemoryPressureWatchdog("model")
    guard._container_id = FULL_ID
    guard._find_cgroup(FULL_ID)
    return guard, cgroup, asked


def test_a_stop_reaches_the_containers_processes_only(contained):
    guard, cgroup, asked = contained

    def number_is_reused():
        cgroup.owner[4243] = "stranger"
        cgroup.update()

    cgroup.before_signal = number_is_reused
    assert guard._kill() is True
    assert cgroup.ended and set(cgroup.ended) == {"container"}
    assert asked == [("update", FULL_ID)]


def test_a_stop_reaches_a_process_that_started_during_it(contained):
    guard, cgroup, _ = contained

    def one_more():
        cgroup.owner[4244] = "container"
        cgroup.update()

    cgroup.before_signal = one_more
    assert guard._kill() is True
    assert cgroup.owner == {}


def test_a_stop_that_left_processes_is_handed_to_docker(contained):
    guard, cgroup, asked = contained
    cgroup.held = True
    assert guard._kill() is True
    assert asked == [("kill", FULL_ID)]


@pytest.mark.parametrize("ended", [True, False])
def test_a_stop_that_took_long_counts_once_the_container_is_empty(monkeypatch, contained, ended):
    """Docker has nothing left to kill then, but its restart policy has to be turned off."""
    guard, cgroup, asked = contained
    cgroup.held = True

    def docker(self, action, body=b""):
        asked.append((action.split("?")[0], self._target()))
        if action.startswith("kill") and ended:
            cgroup.let_go()
        return action == "update"

    monkeypatch.setattr(MemoryPressureWatchdog, "_docker_api", docker)
    assert guard._kill() is ended
    assert asked == [("kill", FULL_ID), *[("update", FULL_ID)] * ended]


def test_a_stop_waits_for_the_container_to_be_empty(monkeypatch, contained):
    guard, cgroup, asked = contained
    monkeypatch.setattr(psi_watchdog, "CGROUP_EMPTY_LIMIT_S", 10.0, raising=False)
    cgroup.held = True
    later = threading.Timer(0.2, cgroup.let_go)
    later.start()
    assert guard._kill() is True
    later.join()
    assert cgroup.owner == {}
    assert asked == [("update", FULL_ID)]
