"""A start that cannot have its ports stops there and leaves what already runs alone (tracker #4864, #4866)."""

import asyncio
import contextlib
import os
import socket
import subprocess
import sys
import time
from pathlib import Path
from types import SimpleNamespace

import pytest

from dreamference.advisor import advisor_link_server
from dreamference.advisor.advisor_http_server import AdvisorHttpServer
from dreamference.advisor.advisor_link_server import AdvisorLinkServer
from dreamference.advisor.state import AdvisorState
from dreamference.config.port_claim import PortClaim
from dreamference.config.port_taken_error import PortTakenError
from dreamference.config.ports import ENGINE_PORT_OFFSET, NODE_LINK_PORT_OFFSET
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.vllm_server import model_gate_door
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_door import ModelGateDoor
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager
from tests.test_advisor_link_server import (  # noqa: F401 - fixtures
    OTHER,
    Generator,
    authority,
    call,
    certificates_of,
    certified,
    nodes,
    primary,
)
from tests.test_advisor_real import box  # noqa: F401 - shared setup fixture
from tests.test_model_gate import _quiet_start
from tests.test_service_port_conflicts import DEADLINE, LOCAL, accepting, certificate, pair

MODEL = "qwen3.8-27b-nvfp4-dflash2"
needs_proc = pytest.mark.skipif(
    not Path("/proc/net/tcp").exists(), reason="reads which process holds a port from /proc"
)


def served(port, process=None):
    limit = time.monotonic() + DEADLINE
    while not accepting(port):
        assert process is None or process.poll() is None, process.communicate()[0]
        assert time.monotonic() < limit, f"nothing listens on {port}"
        time.sleep(0.05)


@contextlib.contextmanager
def service(tmp_path, name, port, front):
    """The product's own entry point, as `test_service_port_conflicts` starts it."""
    folder = tmp_path / "work"
    folder.mkdir(exist_ok=True)
    child = subprocess.Popen(
        [sys.executable, "-m", "tests.test_service_port_conflicts", name, str(port), str(front), "0"],
        cwd=folder,
        env=dict(os.environ, HOME=str(tmp_path), PYTHONPATH=str(Path(__file__).parents[1])),
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )  # fmt: skip
    try:
        yield child
    finally:
        child.kill()
        child.communicate()


@pytest.mark.parametrize("name", ["advisor-link", "gate-link"])
def test_a_second_service_on_the_same_ports_ends_and_the_first_serves_on(tmp_path, name):
    certificate(tmp_path)
    with pair(NODE_LINK_PORT_OFFSET) as (one, two):
        front, link = one.getsockname()[1], two.getsockname()[1]
    with service(tmp_path, name, link, front) as first:
        served(link, first)
        served(front, first)
        with service(tmp_path, name, link, front) as second:
            said, _ = second.communicate(timeout=DEADLINE)
        assert second.returncode > 0 and PortClaim.advice(front) in said, said
        assert first.poll() is None and accepting(front) and accepting(link)


@needs_proc
@pytest.mark.parametrize("held", ["link", "front"])
def test_a_second_advisor_setup_that_fails_leaves_the_running_one(box, held):  # noqa: F811
    one = box()
    if held == "front":
        certificate(Path.home())
    with pair(NODE_LINK_PORT_OFFSET) as (front, link):
        ports = front.getsockname()[1], link.getsockname()[1]
    one.engine.port = ports[0]
    one.engine.start_wait_s = DEADLINE
    assert one.service.setup(0, "peer") == 0, one.lines
    if held == "front":
        served(ports[1])
    assert one.service.setup(0, "peer") == 0, (one.lines, "its own ports are free for the next one")
    running = one.engine._pid()
    before = AdvisorState.read(one.root)

    with socket.socket() as stranger:
        stranger.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        stranger.bind((LOCAL, ports[1] if held == "link" else 0))
        stranger.listen()
        taken = stranger.getsockname()[1]
        if held == "link":  # this machine joined a cluster after the port was gone
            certificate(Path.home())
        else:
            one.engine.port = taken
        assert one.service.setup(0, "peer") == 1
        said = "\n".join(one.lines)
    assert PortClaim.advice(taken) in said and "Nothing was switched" in said
    assert one.engine._pid() == running and AdvisorState.read(one.root) == before
    os.kill(running, 0)
    assert accepting(ports[0])


def _weights_are_here(monkeypatch):
    monkeypatch.setattr(ModelDownloader, "is_model_complete", staticmethod(lambda *a, **k: True))


@pytest.fixture
def gate_box(monkeypatch):
    """A machine whose gate container is a real process on the public and the link port."""
    manager = VLLMServerManager()
    _weights_are_here(monkeypatch)
    _, events = _quiet_start(monkeypatch, manager, gate_starts=True)
    certificate(Path.home())
    with pair(NODE_LINK_PORT_OFFSET) as (one, two):
        port, link = one.getsockname()[1], two.getsockname()[1]
    code = (
        "import socket,sys,time\n"
        "held=[socket.create_server((sys.argv[1], int(p))) for p in sys.argv[2:]]\n"
        "time.sleep(60)"
    )
    pids = {}

    def docker(command, **_):
        events.append(tuple(command[:2]))
        if command[:2] == ["docker", "inspect"]:
            pid = pids.get(command[-1])
            return subprocess.CompletedProcess(command, 0 if pid else 1, f"{pid}\n", "")
        return subprocess.CompletedProcess(command, 0, "", "")

    made = SimpleNamespace(port=port, link=link, events=events, gates=[])

    def gate(*ports):
        child = subprocess.Popen([sys.executable, "-c", code, LOCAL, *map(str, ports)])
        made.gates.append(child)
        pids[ModelGate.container_name(port)] = child.pid
        for number in ports:
            served(number, child)
        return child

    made.gate = gate
    made.start = lambda: manager.start_server(model=MODEL, port=port, background=False)
    monkeypatch.setattr(subprocess, "run", docker)
    yield made
    for child in made.gates:
        child.kill()
        child.wait()


CHANGES = {("docker", "rm"), ("docker", "run"), ("docker", "stop"), ("docker", "kill")}


@needs_proc
@pytest.mark.parametrize("offset", [NODE_LINK_PORT_OFFSET, ENGINE_PORT_OFFSET])
def test_a_second_server_start_that_fails_leaves_the_running_gate(gate_box, capsys, offset):
    taken = gate_box.port + offset
    with socket.socket() as stranger:
        stranger.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        stranger.bind((LOCAL, taken))
        stranger.listen()
        running = gate_box.gate(gate_box.port)
        with pytest.raises(SystemExit) as end:
            gate_box.start()
    assert end.value.code == 1 and PortClaim.advice(taken) in capsys.readouterr().out
    assert not CHANGES & set(gate_box.events) and ("gate", gate_box.port) not in gate_box.events
    assert running.poll() is None and accepting(gate_box.port)


@needs_proc
def test_the_ports_of_the_gate_that_is_replaced_are_free_for_the_next(gate_box):
    gate_box.gate(gate_box.port, gate_box.link)
    gate_box.start()
    assert ("gate", gate_box.port) in gate_box.events and ("docker", "run") in gate_box.events


def test_a_port_taken_while_the_gate_starts_starts_no_engine(monkeypatch, capsys):
    manager = VLLMServerManager()
    _weights_are_here(monkeypatch)
    built, events = _quiet_start(monkeypatch, manager, gate_starts=False)

    def taken(address, port):
        return ("gate", 8000) in events and port == 8000

    monkeypatch.setattr(PortClaim, "taken", staticmethod(taken))
    monkeypatch.setattr(ModelGate, "holds", classmethod(lambda cls, *_: False))
    with pytest.raises(SystemExit) as end:
        manager.start_server(model=MODEL, background=False)
    assert end.value.code == 1 and PortClaim.advice(8000) in capsys.readouterr().out
    assert ("docker", "run") not in events and [kwargs["gate"] for kwargs in built] == [True]


def test_a_front_that_serves_goes_on_when_its_new_link_port_is_taken(
    certified,  # noqa: F811
    tmp_path,
    monkeypatch,
    capsys,
):
    """The machine joins a cluster while another program holds the port: said once, tried again."""
    monkeypatch.setattr(advisor_link_server, "FOLLOW_S", 0.05)
    later = SimpleNamespace(folder=tmp_path / "joins-later")
    certificates_of(monkeypatch, later)
    front = AdvisorHttpServer(Generator(), lambda: True, 0)
    with socket.create_server(("127.0.0.1", 0)) as stranger:
        port = stranger.getsockname()[1]
        AdvisorLinkServer.follow(front.httpd, tmp_path, port)
        later.folder = certified[OTHER].folder
        time.sleep(0.5)
        assert capsys.readouterr().err.count(PortClaim.advice(port)) == 1
        with pytest.raises(PortTakenError):
            AdvisorLinkServer.follow(front.httpd, tmp_path, port)
    served(port)
    assert call(SimpleNamespace(port=port))[0] == 200
    front.httpd.server_close()


def test_a_gate_that_serves_goes_on_when_a_new_docker_network_is_taken(monkeypatch):
    monkeypatch.setattr(model_gate_door, "LOOK_S", 0.02)
    monkeypatch.setattr(ModelGateDoor, "docker_gateways", staticmethod(lambda: {LOCAL: "net"}))
    said, bridges = [], {}

    async def handler(reader, writer):
        writer.close()

    async def opener(address, _network, handle):
        return await asyncio.start_server(handle, *address)

    async def follow():
        with socket.create_server((LOCAL, 0)) as stranger:
            port = stranger.getsockname()[1]
            task = asyncio.create_task(
                ModelGateDoor.follow_docker(bridges, port, handler, opener, said.append)
            )
            await asyncio.sleep(0.3)
            assert not bridges and not task.done()
        await asyncio.sleep(0.3)
        task.cancel()
        assert list(bridges) == [LOCAL]
        bridges[LOCAL].close()
        return port

    port = asyncio.run(follow())
    assert [line for line in said if PortClaim.advice(port) in line] == said[:1]


@pytest.mark.parametrize(
    ("problem", "removed"),
    [
        ("Bind for 127.0.0.1:{port} failed: port is already allocated", True),
        ('Conflict. The container name "/ragon-x" is already in use by container "ab"', False),
        ("no such image", False),
    ],
)
def test_only_the_container_this_start_made_is_removed(monkeypatch, problem, removed):
    ran = []

    def docker(command, **_):
        ran.append(command)
        return subprocess.CompletedProcess(command, 0, "", "")

    monkeypatch.setattr(subprocess, "run", docker)
    failed = subprocess.CompletedProcess(["docker", "run"], 125, "", problem.format(port=4711))
    result = PortClaim.published(failed, "ragon-x", 4711)
    assert result.returncode == 125
    assert ran == ([["docker", "rm", "-f", "ragon-x"]] if removed else [])
    assert (result.stderr == PortClaim.advice(4711)) is removed
