"""A start that cannot have its ports stops there and leaves what already runs alone (tracker #4864, #4866)."""

import asyncio
import contextlib
import errno
import os
import random
import socket
import subprocess
import sys
import time
from http.server import HTTPServer
from pathlib import Path
from socketserver import ThreadingMixIn
from types import SimpleNamespace

import pytest

from dreamference.accounts.accounts_secondary import AccountsSecondary
from dreamference.accounts.accounts_service import AccountsService
from dreamference.accounts.accounts_store import AccountsStore
from dreamference.advisor import advisor_link_server
from dreamference.advisor.advisor_http_server import AdvisorHttpServer
from dreamference.advisor.advisor_link_server import AdvisorLinkServer
from dreamference.advisor.state import AdvisorState
from dreamference.chat.siglip_onnx_server import StubSiglipBackend, serve
from dreamference.audit.preview_page import PreviewPage
from dreamference.config.port_claim import PortClaim
from dreamference.config.port_taken_error import PortTakenError
from dreamference.config.ports import ENGINE_PORT_OFFSET, NODE_LINK_PORT_OFFSET
from dreamference.hardware.model_downloader import ModelDownloader
from dreamference.hardware.model_matrix_registry import (
    DEFAULT_DIFFUSION_MODEL_ALIAS,
    DEFAULT_MODEL_ALIAS,
)
from dreamference.vllm_server import (
    DiffusionServerManager,
    diffusion_openai_service,
    diffusion_server_manager,
    model_gate_door,
)
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_door import ModelGateDoor
from dreamference.vllm_server.vllm_server_manager import VLLMServerManager
from tests.port_claims import CLAIMABLE, claim_port, mark_if_free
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
from tests.test_service_port_conflicts import DEADLINE, LOCAL, accepting, certificate

MODEL = "qwen3.8-27b-nvfp4-dflash2"
needs_proc = pytest.mark.skipif(
    not Path("/proc/net/tcp").exists(), reason="reads which process holds a port from /proc"
)
OTHER_LOCAL = "127.0.0.2"  # another address of this machine, as a Docker network's gateway is
needs_other_local = pytest.mark.skipif(
    not sys.platform.startswith("linux"), reason="only Linux answers on all of 127.0.0.0/8"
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


def test_a_live_claim_refuses_a_claim_that_shares_a_derived_port():
    step = NODE_LINK_PORT_OFFSET - ENGINE_PORT_OFFSET

    def free(port):
        with contextlib.ExitStack() as trial:
            return mark_if_free(port, trial)

    with contextlib.ExitStack() as marks:
        for port in random.sample(CLAIMABLE[:-step], len(CLAIMABLE) - step):
            if free(port + step) and mark_if_free(port, marks):
                break
        else:
            pytest.fail("no two bases to claim")
        assert not mark_if_free(port + step, marks)


def test_a_single_claim_leaves_tcp_for_its_service():
    with claim_port() as port, contextlib.ExitStack() as other:
        assert not mark_if_free(port, other, derived=False)
        with socket.create_server((LOCAL, port)):
            assert accepting(port)


@pytest.mark.parametrize("name", ["advisor-link", "gate-link"])
def test_a_second_service_on_the_same_ports_ends_and_the_first_serves_on(tmp_path, claim, name):
    certificate(tmp_path)
    front = claim(derived=True)
    link = front + NODE_LINK_PORT_OFFSET
    with service(tmp_path, name, link, front) as first:
        served(link, first)
        served(front, first)
        with service(tmp_path, name, link, front) as second:
            said, _ = second.communicate(timeout=DEADLINE)
        assert second.returncode > 0 and PortClaim.advice(front) in said, said
        assert first.poll() is None and accepting(front) and accepting(link)


@needs_proc
@pytest.mark.parametrize("held", ["link", "front"])
def test_a_second_advisor_setup_that_fails_leaves_the_running_one(box, claim, held):  # noqa: F811
    one = box()
    if held == "front":
        certificate(Path.home())
    front = claim(derived=True)
    ports = front, front + NODE_LINK_PORT_OFFSET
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
        stranger.bind((LOCAL, ports[1] if held == "link" else claim(derived=True)))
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
def gate_box(monkeypatch, claim):
    """A machine whose gate container is a real process on the public and the link port."""
    manager = VLLMServerManager()
    _weights_are_here(monkeypatch)
    _, events = _quiet_start(monkeypatch, manager, gate_starts=True)
    certificate(Path.home())
    port = claim(derived=True)
    link = port + NODE_LINK_PORT_OFFSET
    code = (
        "import socket,sys,time\n"
        "held=[socket.create_server((sys.argv[1], int(p))) for p in sys.argv[2:]]\n"
        "time.sleep(60)"
    )
    pids, shown = {}, {}

    def docker(command, **_):
        events.append(tuple(command[:2]))
        if command[:2] == ["docker", "inspect"]:
            pid = pids.get(command[-1])
            return subprocess.CompletedProcess(command, 0 if pid else 1, f"{pid}\n", "")
        if command[:2] == ["docker", "exec"]:
            return subprocess.CompletedProcess(command, 0, shown.get(command[2], ""), "")
        return subprocess.CompletedProcess(command, 0, "", "")

    made = SimpleNamespace(port=port, link=link, events=events, gates=[], pids=pids, shown=shown)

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


@pytest.fixture
def no_reverse_dns(monkeypatch, stock_http_server_bind):
    def fail_lookup(_address):
        pytest.fail("HTTP listener tried reverse DNS during startup")

    monkeypatch.setattr(socket, "getfqdn", fail_lookup)


def test_advisor_binds_without_reverse_dns_before_its_companion(no_reverse_dns):
    observed = []

    def companion(httpd):
        observed.append(httpd.server_port)
        assert not accepting(httpd.server_port)

    server = AdvisorHttpServer(Generator(), lambda: True, 0, beside=companion)
    with server.httpd:
        assert server.httpd.server_name == server.httpd.server_address[0]
        assert observed == [server.port]
        assert accepting(server.port)


@pytest.mark.parametrize("host", ["127.0.0.1", "::1"], ids=["ipv4", "ipv6"])
def test_siglip_binds_without_reverse_dns(no_reverse_dns, host):
    with serve(StubSiglipBackend(), host=host, port=0) as server:
        assert server.server_name == host == server.server_address[0]
        assert server.server_port == server.server_address[1] > 0


@pytest.mark.xfail(strict=True, reason="bug #7094: accounts bind calls reverse DNS")
@pytest.mark.parametrize("role", ["primary", "secondary"])
def test_accounts_bind_without_reverse_dns(no_reverse_dns, tmp_path, role):
    if role == "primary":
        store = AccountsStore(tmp_path / "accounts.db", primary_name="node", audit_sink=[].append)
        accounts = AccountsService.build(store)
    else:
        accounts = AccountsSecondary("https://127.0.0.1")
    with AccountsService.server(accounts, port=0) as server:
        assert server.server_name == server.server_address[0]
        assert isinstance(server, ThreadingMixIn) == (role == "primary")
        assert accepting(server.server_port)


@pytest.mark.xfail(strict=True, reason="bug #7094: audit preview bind calls reverse DNS")
def test_audit_preview_binds_without_reverse_dns(no_reverse_dns):
    with PreviewPage() as preview:
        assert accepting(preview.port)


@pytest.mark.xfail(strict=True, reason="bug #7094: diffusion bind calls reverse DNS")
def test_diffusion_binds_without_reverse_dns(no_reverse_dns, monkeypatch):
    def after_bind(server):
        with server:
            assert server.server_name == server.server_address[0]
            assert accepting(server.server_port)

    monkeypatch.setenv(diffusion_openai_service.MODEL_ID_ENV, "no/model")
    monkeypatch.setenv(diffusion_openai_service.PORT_ENV, "0")
    monkeypatch.setattr(diffusion_openai_service.DiffusionModelRunner, "load", lambda self: None)
    monkeypatch.setattr(HTTPServer, "serve_forever", after_bind)
    diffusion_openai_service.main()


def test_a_front_that_serves_goes_on_when_its_new_link_port_is_taken(
    certified,  # noqa: F811
    tmp_path,
    monkeypatch,
    capsys,
    claim,
):
    """The machine joins a cluster while another program holds the port: said once, tried again."""
    monkeypatch.setattr(advisor_link_server, "FOLLOW_S", 0.05)
    later = SimpleNamespace(folder=tmp_path / "joins-later")
    certificates_of(monkeypatch, later)
    front = AdvisorHttpServer(Generator(), lambda: True, 0)
    port = claim(derived=True)
    refused, opened = [], AdvisorLinkServer._opened

    def count_refusals(cls, *args):
        try:
            return opened(*args)
        except PortTakenError:
            refused.append(None)
            raise

    monkeypatch.setattr(AdvisorLinkServer, "_opened", classmethod(count_refusals))
    with socket.create_server(("127.0.0.1", port)):
        AdvisorLinkServer.follow(front.httpd, tmp_path, port)
        later.folder = certified[OTHER].folder
        deadline = time.monotonic() + 10
        diagnostic = ""
        while len(refused) < 3 or PortClaim.advice(port) not in diagnostic:  # tried again, twice
            assert time.monotonic() < deadline, diagnostic
            time.sleep(0.02)
            diagnostic += capsys.readouterr().err
        assert diagnostic.count(PortClaim.advice(port)) == 1
        with pytest.raises(PortTakenError):
            AdvisorLinkServer.follow(front.httpd, tmp_path, port)
    served(port)
    assert call(SimpleNamespace(port=port))[0] == 200
    front.httpd.server_close()


def test_a_gate_that_serves_goes_on_when_a_new_docker_network_is_taken(monkeypatch, claim):
    monkeypatch.setattr(model_gate_door, "LOOK_S", 0.02)
    said, bridges, looks = [], {}, []

    def gateways():
        looks.append(None)
        return {LOCAL: "net"}

    monkeypatch.setattr(ModelGateDoor, "docker_gateways", staticmethod(gateways))

    async def handler(reader, writer):
        writer.close()

    async def follow():
        port = claim(derived=True)
        reported, opened = asyncio.Event(), asyncio.Event()

        def report(line):
            said.append(line)
            reported.set()

        async def opener(address, _network, handle):
            server = await asyncio.start_server(handle, *address)
            opened.set()
            return server

        async def looked_again():
            seen = len(looks)
            while len(looks) < seen + 3:  # refused again, and not said again
                await asyncio.sleep(0.01)

        with socket.create_server((LOCAL, port)):
            task = asyncio.create_task(
                ModelGateDoor.follow_docker(bridges, port, handler, opener, report)
            )
            try:
                await asyncio.wait_for(reported.wait(), 10)
                await asyncio.wait_for(looked_again(), 10)
                assert not bridges and not task.done()
            except BaseException:
                task.cancel()
                await asyncio.gather(task, return_exceptions=True)
                raise
        try:
            await asyncio.wait_for(opened.wait(), 10)
            assert list(bridges) == [LOCAL]
        finally:
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)
        return port

    port = asyncio.run(follow())
    assert [line for line in said if PortClaim.advice(port) in line] == said[:1]


@needs_other_local
def test_a_local_gate_retries_a_failed_network_enumeration(monkeypatch):
    """The bridge that serves stays open over one failed look, and a later look adds another."""
    looks = []

    def interfaces():
        looks.append(1)
        if len(looks) == 1:
            raise OSError(errno.ENOBUFS, "No buffer space available")
        return []

    def gateways(real=ModelGateDoor.docker_gateways):
        real()  # the look itself; this machine's own networks do not count here
        return {LOCAL: "net", OTHER_LOCAL: "other"}

    monkeypatch.setattr(model_gate_door, "LOOK_S", 0.02)
    monkeypatch.setattr(socket, "if_nameindex", interfaces)
    monkeypatch.setattr(ModelGateDoor, "docker_gateways", staticmethod(gateways))
    bridges = {}

    async def handler(reader, writer):
        writer.close()

    async def opener(address, _network, handle):
        return await asyncio.start_server(handle, *address)

    async def follow():
        bridges[LOCAL] = first = await opener((LOCAL, 0), "net", handler)
        port = first.sockets[0].getsockname()[1]
        task = asyncio.create_task(
            ModelGateDoor.follow_docker(bridges, port, handler, opener, lambda _line: None)
        )
        limit = time.monotonic() + DEADLINE
        while OTHER_LOCAL not in bridges and not task.done() and time.monotonic() < limit:
            await asyncio.sleep(0.02)
        try:
            assert not task.done(), "the follower ended"
            assert bridges[LOCAL] is first
            assert first.is_serving()
            assert OTHER_LOCAL in bridges
            assert len(looks) > 1
        finally:
            task.cancel()
            await asyncio.gather(task, return_exceptions=True)
        assert not first.is_serving(), "a cancelled follower closes what it served"

    asyncio.run(follow())


@pytest.mark.parametrize(
    ("problem", "made", "removed"),
    [
        ("Bind for 127.0.0.1:{port} failed: port is already allocated", "ab" * 32, True),
        ("Bind for 127.0.0.1:{port} failed: port is already allocated", "", False),
        ('Conflict. The container name "/ragon-x" is already in use by container "ab"', "", False),
        ("no such image", "", False),
    ],
)
def test_only_the_container_this_start_made_is_removed(monkeypatch, problem, made, removed):
    ran = []

    def docker(command, **_):
        ran.append(command)
        return subprocess.CompletedProcess(command, 0, "", "")

    monkeypatch.setattr(subprocess, "run", docker)
    failed = subprocess.CompletedProcess(["docker", "run"], 125, made, problem.format(port=4711))
    result = PortClaim.published(failed, 4711)
    assert result.returncode == 125
    assert ran == ([["docker", "rm", "-f", made]] if removed else [])
    assert (result.stderr == PortClaim.advice(4711)) is ("allocated" in problem)


NO_PROCESS = 2**22 + 1  # above the highest process number of Linux


@needs_proc
@needs_other_local
def test_a_gate_is_not_replaced_when_a_stranger_has_the_port_on_a_docker_network(
    gate_box, monkeypatch, capsys
):
    """The gate that runs has the same port number, on another address."""
    monkeypatch.setattr(ModelGate, "local_only", classmethod(lambda cls: True))
    monkeypatch.setattr(ModelGateDoor, "docker_gateways", staticmethod(lambda: {OTHER_LOCAL: "n"}))
    with socket.create_server((OTHER_LOCAL, gate_box.port)):
        running = gate_box.gate(gate_box.port)
        with pytest.raises(SystemExit):
            gate_box.start()
    assert PortClaim.advice(gate_box.port) in capsys.readouterr().out
    assert not CHANGES & set(gate_box.events) and ("gate", gate_box.port) not in gate_box.events
    assert running.poll() is None and accepting(gate_box.port)


@needs_proc
@pytest.mark.parametrize("pid", [1, NO_PROCESS], ids=["another-users", "gone"])
def test_a_container_whose_sockets_nobody_shows_proves_nothing(gate_box, capsys, pid):
    gate_box.pids[ModelGate.container_name(gate_box.port)] = pid
    with socket.create_server((LOCAL, gate_box.port)), pytest.raises(SystemExit):
        gate_box.start()
    assert PortClaim.advice(gate_box.port) in capsys.readouterr().out
    assert not CHANGES & set(gate_box.events)


@needs_proc
def test_an_engine_of_another_user_is_replaced_when_its_container_shows_the_socket(gate_box):
    """The host's user may not look into root's process; the container's own user may."""
    name = f"dreamference-vllm-{gate_box.port}"
    gate_box.pids[name] = NO_PROCESS
    with socket.create_server((LOCAL, ModelGate.engine_port(gate_box.port))) as engine:
        inode = os.fstat(engine.fileno()).st_ino
        gate_box.shown[name] = f"lrwx------ 1 root root 64 Dec 27 17:00 3 -> socket:[{inode}]\n"
        gate_box.start()
    assert ("docker", "run") in gate_box.events


@needs_proc
@needs_other_local
def test_an_advisor_setup_sees_a_stranger_beside_its_own_front(box, claim, monkeypatch):  # noqa: F811
    certificate(Path.home())
    engine = box().engine
    engine.port = claim(derived=True)
    port = engine.port + NODE_LINK_PORT_OFFSET
    monkeypatch.setattr(engine, "_pid", os.getpid)
    with socket.create_server((LOCAL, port)):
        assert engine.port_refusal(0) == ""
        code = (
            "import socket,sys,time\n"
            "held=socket.create_server((sys.argv[1], int(sys.argv[2])))\n"
            "print(flush=True)\ntime.sleep(60)"
        )
        stranger = subprocess.Popen(
            [sys.executable, "-c", code, OTHER_LOCAL, str(port)], stdout=subprocess.PIPE
        )
        try:
            stranger.stdout.readline()
            assert engine.port_refusal(0) == PortClaim.advice(port)
        finally:
            stranger.kill()
            stranger.communicate()


@needs_proc
def test_a_listener_table_that_cannot_be_read_proves_nothing(gate_box, monkeypatch, capsys):
    read = Path.read_text

    def closed(path, *args, **kwargs):
        if path.match("/proc/*/net/tcp"):
            raise PermissionError(errno.EACCES, "not shown")
        return read(path, *args, **kwargs)

    with socket.create_server((LOCAL, gate_box.port)):
        monkeypatch.setattr(Path, "read_text", closed)
        with pytest.raises(SystemExit):
            gate_box.start()
    assert PortClaim.advice(gate_box.port) in capsys.readouterr().out
    assert not CHANGES & set(gate_box.events)


SERVICE = (
    "import runpy, sys, time; time.sleep({}); runpy.run_path(sys.argv[1], run_name='__main__')"
)


@needs_other_local
@pytest.mark.parametrize(
    ("late", "delay"),
    [(False, 0), (True, 0), (True, 1), (False, 60)],
    ids=["another-address", "lost-after-the-look", "lost-on-the-last-look", "still-starts"],
)
def test_a_diffusion_start_says_what_became_of_its_service(
    tmp_path, monkeypatch, capsys, claim, late, delay
):
    """The container is the real service; only a model that loads is missing."""
    run, made, log = subprocess.run, "cd" * 32, tmp_path / "log"
    monkeypatch.setattr(diffusion_server_manager, "START_WAIT_S", 0.1 if delay else 20)
    removed, children = [], []
    with contextlib.ExitStack() as held:
        stranger = held.enter_context(socket.socket())
        port = claim(derived=True)
        stranger.bind((LOCAL if late else OTHER_LOCAL, port))
        (stranger.close if late else stranger.listen)()

        def docker(command, **kwargs):
            out, asked = "", command[1]
            if asked == "run":
                if late:
                    held.enter_context(socket.create_server((LOCAL, port)))
                env = dict(os.environ, HOME=str(tmp_path), DREAMFERENCE_DIFFUSION_PORT=str(port))
                env["DREAMFERENCE_DIFFUSION_MODEL_ID"] = "no/model"
                with log.open("w") as file:
                    children.append(
                        subprocess.Popen(
                            [
                                sys.executable,
                                "-c",
                                SERVICE.format(delay),
                                diffusion_openai_service.__file__,
                            ],
                            env=env,
                            stdout=file,
                            stderr=file,
                        )
                    )
                out = f"{made}\n"
            elif asked == "inspect":
                assert command[-1] == made
                out = "running 0\n" if children[0].poll() is None else "restarting 1\n"
            elif asked == "logs":
                if late and delay:  # it ends while Docker reads them
                    children[0].wait(timeout=30)
                out = log.read_text()
            elif asked == "rm" and children:
                removed.append(command[-1])
            elif command[0] != "docker":
                return run(command, **kwargs)
            return subprocess.CompletedProcess(command, 0, out, "")

        manager = DiffusionServerManager(host=f"http://localhost:{port}")
        monkeypatch.setattr(manager, "require_everything_here", lambda *args: None)
        monkeypatch.setattr(manager, "image_is_here", lambda *_: True)
        monkeypatch.setattr(subprocess, "run", docker)
        try:
            started = manager.start_server(
                DEFAULT_DIFFUSION_MODEL_ALIAS, DEFAULT_MODEL_ALIAS, port=port
            )
            assert started is not (late or delay > 0), log.read_text()
            assert (started or manager.still_starts) is (children[0].poll() is None)
        finally:
            for child in children:
                child.kill()
                child.wait()
    said = capsys.readouterr().out
    assert removed == ([made] if late else [])
    assert (PortClaim.advice(port) in said) is late and ("' started (" in said) is started
    assert ("still starting" in said) is manager.still_starts


def test_a_diffusion_service_without_its_port_loads_no_model(monkeypatch):
    loaded = []
    monkeypatch.setenv(diffusion_openai_service.MODEL_ID_ENV, "no/model")
    monkeypatch.setattr(
        diffusion_openai_service.DiffusionModelRunner, "load", lambda self: loaded.append(self)
    )
    with socket.create_server((LOCAL, 0)) as stranger:
        monkeypatch.setenv(diffusion_openai_service.PORT_ENV, str(stranger.getsockname()[1]))
        with pytest.raises(OSError):
            diffusion_openai_service.main()
    assert not loaded


@pytest.mark.parametrize(("platform", "taken"), [("win32", True), ("linux", False)])
def test_windows_denies_a_port_that_another_program_holds_alone(monkeypatch, platform, taken):
    """Elsewhere "denied" is a port below 1024, which nobody need hold."""

    class Denied(socket.socket):
        def bind(self, _address):
            raise PermissionError(errno.EACCES, "access denied")

    monkeypatch.setattr(sys, "platform", platform)
    monkeypatch.setattr(socket, "socket", Denied)
    assert PortClaim.taken(LOCAL, 4711) is taken
    with pytest.raises(PortTakenError if taken else PermissionError), PortClaim.named(4711):
        raise PermissionError(errno.EACCES, "access denied")


@pytest.mark.skipif(not sys.platform.startswith("win"), reason="Windows' own rule for a port")
@pytest.mark.parametrize("address", [LOCAL, "0.0.0.0"])
def test_an_exclusive_listener_on_windows_is_seen(address):
    with socket.socket() as stranger:
        stranger.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        stranger.bind((address, 0))
        stranger.listen()
        assert PortClaim.taken(LOCAL, stranger.getsockname()[1])
