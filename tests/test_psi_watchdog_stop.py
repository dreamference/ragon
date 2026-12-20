"""Memory-pressure watchdog stop and trip behavior."""

import io
import sys
from types import SimpleNamespace

import pytest

from dreamference.vllm_server.psi_watchdog import MemoryPressureWatchdog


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
