"""Second round of tests for 0.9.11 changes in dreamference/vllm_server that had none."""

import asyncio
import socket
from types import SimpleNamespace

from dreamference.vllm_server import model_gate_tls, psi_watchdog
from dreamference.vllm_server.host_safety_setup import HostSafetySetup
from dreamference.vllm_server.model_gate_tls import ModelGateTls
from dreamference.vllm_server.psi_watchdog import MemoryPressureWatchdog


def test_peek_falls_back_to_select_when_the_loop_has_no_add_reader(monkeypatch):
    """A selector-less loop (Windows proactor) raises NotImplementedError; peek must still return."""
    left, right = socket.socketpair()
    left.setblocking(False)
    seen: list[tuple] = []

    async def scenario() -> bytes:
        loop = asyncio.get_running_loop()

        def refuse(*_args):
            raise NotImplementedError

        monkeypatch.setattr(loop, "add_reader", refuse)
        real_select = __import__("select").select

        def spy(*args):
            seen.append(args)
            right.send(b"G")  # data arrives while the helper thread waits
            return real_select(*args)

        # The gate's own name for the module, not `select.select`, which every caller shares (#3914).
        monkeypatch.setattr(model_gate_tls, "select", SimpleNamespace(select=spy))
        # Another caller of the standard `select`, as the event loop itself is on Windows (#3914).
        real_select([right], [], [], 0)
        __import__("select").select([right], [], [], 0)
        return await asyncio.wait_for(ModelGateTls.peek(left), 5)

    try:
        assert asyncio.run(scenario()) == b"G"
    finally:
        left.close()
        right.close()
    assert seen and seen[0][0] == [left]


def test_docker_api_answers_false_without_af_unix_and_never_opens_a_socket(monkeypatch):
    """No AF_UNIX (Windows) means the kill reports failure instead of raising AttributeError."""
    monkeypatch.delenv("DOCKER_HOST", raising=False)
    monkeypatch.delattr(socket, "AF_UNIX", raising=False)
    opened: list[object] = []
    monkeypatch.setattr(psi_watchdog.socket, "socket", lambda *a, **k: opened.append(a))
    dog = MemoryPressureWatchdog("name")
    dog._container_id = "abc123"
    assert dog._docker_api("kill?signal=SIGKILL") is False
    assert opened == []


def test_docker_api_refuses_a_tcp_docker_host_before_touching_a_socket(monkeypatch):
    monkeypatch.setenv("DOCKER_HOST", "tcp://127.0.0.1:2375")
    opened: list[object] = []
    monkeypatch.setattr(psi_watchdog.socket, "socket", lambda *a, **k: opened.append(a))
    dog = MemoryPressureWatchdog("name")
    dog._container_id = "abc123"
    assert dog._docker_api("kill") is False
    assert opened == []


def test_host_safety_steps_include_the_browser_sandbox_step(monkeypatch):
    """`steps()` applies the clean-browser AppArmor step, and drops it when there is none."""
    for name in (
        "_sysstat_step", "_oom_step", "_swap_step", "_container_step", "_strix_halo_step",
        "_sandbox_step", "_wifi_step", "_network_retry_step",
    ):  # fmt: skip
        monkeypatch.setattr(HostSafetySetup, name, classmethod(lambda cls: None))
    monkeypatch.setattr(HostSafetySetup, "_sysctl_steps", classmethod(lambda cls: []))
    step = {"name": "browser profile", "why": "x", "commands": [["true"]]}
    monkeypatch.setattr(HostSafetySetup, "_browser_sandbox_step", classmethod(lambda cls: step))
    assert HostSafetySetup.steps() == [step]
    monkeypatch.setattr(HostSafetySetup, "_browser_sandbox_step", classmethod(lambda cls: None))
    assert HostSafetySetup.steps() == []


def test_browser_sandbox_step_delegates_to_the_clean_browser_installer(monkeypatch):
    from dreamference.runner.clean_browser_installer import CleanBrowserInstaller

    sentinel = {"name": "n"}
    monkeypatch.setattr(
        CleanBrowserInstaller, "linux_apparmor_step", classmethod(lambda cls: sentinel)
    )
    assert HostSafetySetup._browser_sandbox_step() is sentinel
