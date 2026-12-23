"""The primary's door (specs/DREAMFERENCE_FRONTDOOR.md §2.2, R9, R10, R12, R14; OP19, OP20, OP23).

The door runs as systemd starts it: a process of its own that is handed a listening socket. Behind
it are the real gate and a stand-in for `ragon web`, whose own end is tested in Rust. The client
trusts the cluster's authority alone and asks for `ragon.local` at an address of this machine that
is not loopback, so what a second machine sees is what is checked.
"""

import asyncio
import contextlib
import json
import os
import re
import shutil
import socket
import ssl
import stat
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import ClassVar

import pytest

from dreamference.node.avahi_bus import COLLISION, ESTABLISHED, AvahiBus
from dreamference.node.cluster_door import LINGER_S, WEB_SOCKET, ClusterDoor
from dreamference.node.cluster_door_setup import SERVICE_UNIT, SOCKET_UNIT, ClusterDoorSetup
from dreamference.node.cluster_name import ClusterName
from dreamference.node.cluster_name_publisher import ClusterNamePublisher
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server import model_gate_service
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_door import ModelGateDoor
from dreamference.vllm_server.model_gate_service import ModelGateService
from tests.test_cluster_certificates import authority, primary, pytestmark  # noqa: F401

REPO = Path(__file__).resolve().parents[1]
HOST = "ragon.local"
MODEL_PORT = 8000
BIG = 8 << 20
WAIT_S = 20.0
DOOR = """
import asyncio, os, sys
from pathlib import Path
from dreamference.node.cluster_door import ClusterDoor
os.dup2(int(sys.argv[1]), 3)
os.environ.update(LISTEN_FDS="1", LISTEN_PID=str(os.getpid()))
door = ClusterDoor(int(sys.argv[2]), Path(sys.argv[3]))
asyncio.run(door.serve(door.inherited(), publish=False))
"""


# The suite lets a test connect to loopback only. The client's side of a connection to this
# machine's own network address is therefore a process of its own; nothing leaves the machine.
RELAY = """
import asyncio, sys
async def copy(source, target):
    try:
        while data := await source.read(65536):
            target.write(data)
            await target.drain()
    except OSError:
        pass
async def relay(reader, writer):
    source, target = await asyncio.open_connection(sys.argv[1], int(sys.argv[2]))
    ways = [asyncio.create_task(copy(reader, target)), asyncio.create_task(copy(source, writer))]
    await asyncio.wait(ways, return_when=asyncio.FIRST_COMPLETED)
    for side in (writer, target):
        side.close()
async def main():
    server = await asyncio.start_server(relay, "127.0.0.1", 0)
    print(server.sockets[0].getsockname()[1], flush=True)
    await server.serve_forever()
asyncio.run(main())
"""
REACH = """
import socket, sys
with socket.create_connection((sys.argv[1], int(sys.argv[2])), 5) as link:
    link.sendall(b"GET /healthz HTTP/1.1\\r\\nHost: x\\r\\n\\r\\n")
    print(len(link.recv(100)))
"""


def lan_address():
    """An address of this machine that is not loopback."""
    for address in AvahiBus.own_addresses():
        if ":" not in address:
            return address
    pytest.skip("this machine has no network address")
    raise AssertionError


class Loop:
    """An event loop in a thread, for the servers behind the door."""

    def __init__(self):
        self.loop = asyncio.new_event_loop()
        self.thread = threading.Thread(target=self.loop.run_forever, daemon=True)
        self.thread.start()

    def run(self, work):
        return asyncio.run_coroutine_threadsafe(work, self.loop).result(WAIT_S)

    def stop(self):
        async def end():
            tasks = asyncio.all_tasks() - {asyncio.current_task()}
            for task in tasks:
                task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)

        self.run(end())
        self.loop.call_soon_threadsafe(self.loop.stop)
        self.thread.join(WAIT_S)
        self.loop.close()


class Behind:
    """The engine and the web page: they record what comes and answer by path."""

    def __init__(self):
        self.seen = []
        self.release = threading.Event()
        self.ended = threading.Event()

    async def web(self, reader, writer):
        line = (await reader.readuntil(b"\r\n")).decode()
        await self.answer(reader, writer, line.split(" ")[1])

    async def engine(self, reader, writer):
        await self.answer(reader, writer, None)

    async def answer(self, reader, writer, peer):
        try:
            head = await reader.readuntil(b"\r\n\r\n")
            path = head.split(b" ")[1].decode()
            self.seen.append((path, peer, head))
            await self.ANSWERS.get(path, Behind.plain)(self, reader, writer, (path, peer))
            await writer.drain()
        except (OSError, asyncio.IncompleteReadError):
            self.ended.set()
        finally:
            writer.close()

    async def plain(self, _reader, writer, seen):
        body = json.dumps(dict(zip(("path", "peer"), seen, strict=True))).encode()
        writer.write(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n"
            b"Content-Length: %d\r\n\r\n%s" % (len(body), body)
        )

    async def echo(self, reader, writer, _seen):
        writer.write(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n")
        while data := await reader.read(1 << 16):
            writer.write(data)

    async def slow(self, _reader, writer, _seen):
        writer.write(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\ndata: one\n\n")
        await writer.drain()
        await asyncio.to_thread(self.release.wait, WAIT_S)
        writer.write(b"data: two\n\n")

    async def held(self, reader, writer, _seen):
        writer.write(b"HTTP/1.1 200 OK\r\n\r\nheld")
        await writer.drain()
        await reader.read(1)
        self.ended.set()

    async def upload(self, reader, writer, _seen):
        got = 0
        while got < BIG:
            got += len(await reader.read(1 << 16))
            if got < 1 << 20:
                await asyncio.sleep(0.01)
        writer.write(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n%d" % got)

    async def refuse(self, _reader, writer, _seen):
        writer.write(b"HTTP/1.1 413 Too Large\r\nConnection: close\r\n\r\ntoo large")

    async def large(self, _reader, writer, _seen):
        writer.write(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n" + b"x" * BIG)

    ANSWERS: ClassVar[dict] = {
        "/ws": echo,
        "/slow": slow,
        "/held": held,
        "/upload": upload,
        "/refused": refuse,
        "/large": large,
    }


class Door:
    """The door in a process of its own, on a port systemd would have opened."""

    def __init__(self, folder, behind, home):
        self.behind = behind
        self.address = lan_address()
        self.listener = socket.create_server(("0.0.0.0", 0))
        self.port = self.listener.getsockname()[1]
        self.log = (folder / "door.log").open("w+")
        self.process = subprocess.Popen(
            [sys.executable, "-c", DOOR, str(self.listener.fileno()), "8000", str(folder / "g")],
            pass_fds=[self.listener.fileno()],
            env={**os.environ, "HOME": str(home), "PYTHONPATH": str(REPO)},
            stderr=self.log,
        )
        self.relays = {}

    def connect(self, address=None):
        context = ssl.create_default_context(cafile=str(ClusterTls.directory() / "trust.pem"))
        raw = socket.create_connection(("127.0.0.1", self.relay(address or self.address)), WAIT_S)
        return context.wrap_socket(raw, server_hostname=HOST)

    def relay(self, address):
        """The loopback port from which a process of its own connects to the door at `address`."""
        if address not in self.relays:
            process = subprocess.Popen(
                [sys.executable, "-c", RELAY, address, str(self.port)],
                stdout=subprocess.PIPE,
                text=True,
            )
            self.relays[address] = process, int(process.stdout.readline())
        return self.relays[address][1]

    def ask(self, path, more="", body=b"", method="GET", address=None):
        """The status and the body of one answer."""
        with self.connect(address) as link:
            head = f"{method} {path} HTTP/1.1\r\nHost: {HOST}\r\n{more}\r\n"
            link.sendall(head.encode() + body)
            return self.read(link)

    @staticmethod
    def read(link):
        data = b""
        while chunk := link.recv(1 << 16):
            data += chunk
        head, _, body = data.partition(b"\r\n\r\n")
        return int(head.split(b" ")[1]), body

    def stop(self):
        for process in (self.process, *(process for process, _ in self.relays.values())):
            process.terminate()
            process.wait(WAIT_S)
        self.log.close()
        self.listener.close()


@pytest.fixture
def door(primary, tmp_path_factory):  # noqa: F811
    """The primary with its certificate, a gate, a page and the door before both."""
    NodeCertificate.ensure_primary(ClusterName.names())
    # Short: a Unix socket's path has room for about 100 characters.
    folder = Path(subprocess.check_output(["mktemp", "-d", "/tmp/doorXXXXXX"], text=True).strip())
    (folder / "g/runtime").mkdir(parents=True)
    home = folder / "h"
    home.mkdir()
    for part in (".config", ".local"):
        (home / part).symlink_to(Path.home() / part)
    behind, loop = Behind(), Loop()
    web = home.joinpath(WEB_SOCKET.removeprefix("~/"))
    web.parent.mkdir(parents=True, exist_ok=True)

    async def start():
        engine = await asyncio.start_server(behind.engine, "127.0.0.1", 0)
        gate = ModelGateService(
            ("127.0.0.1", 0), engine.sockets[0].getsockname()[:2], str(folder / "g")
        )
        await gate.start()
        await gate.start_door(MODEL_PORT)
        # Bound by its short name; the page's own folder is below pytest's long one.
        page = await asyncio.start_unix_server(behind.web, path=str(web))
        return engine, gate, page

    kept = loop.run(start())
    made = Door(folder, behind, home)
    made.gate, made.loop, made.kept = kept[1], loop, kept
    made.behind_folder = folder / "g"
    yield made
    made.stop()
    behind.release.set()
    loop.stop()
    shutil.rmtree(folder)


# -- the issue's test ---------------------------------------------------------------------------------


def test_page_sign_in_and_models_answer_on_one_port_under_the_clusters_name(door):
    status, body = door.ask("/")
    assert (status, json.loads(body)["path"]) == (200, "/")
    assert door.ask("/signin")[0] == 200
    status, body = door.ask("/v1/models")
    assert (status, json.loads(body)["path"]) == (200, "/v1/models")
    # The page and the engine see one request each connection, whatever the client asks for.
    door.ask("/again", "Connection: keep-alive\r\n")
    path, peer, head = door.behind.seen[-1]
    assert (path, peer) == ("/again", door.address)
    assert b"Connection: close" in head and b"keep-alive" not in head


def test_a_changed_address_needs_no_change_at_the_client(door):
    """The certificate names the cluster, not an address: the same client works at another one."""
    for address in ("127.0.0.2", "127.0.0.1", door.address):
        assert door.ask("/v1/models", address=address)[0] == 200


def test_the_gate_at_the_door_shows_the_clusters_authority(door):
    status, body = door.ask("/ragon/v1/info")
    info = json.loads(body)
    pem = ClusterTls.authority_pem()
    assert status == 200 and info["tls"] is True
    digest = subprocess.run(
        ["openssl", "x509", "-noout", "-fingerprint", "-sha256"],
        input=pem,
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    assert digest.strip().endswith(info["ca_fingerprint_sha256"])
    assert door.ask("/ragon/v1/ca.pem") == (200, pem.encode())
    # On its own port the gate shows its own certificate's, as before.
    assert door.gate.node_info()["ca_fingerprint_sha256"] is None


def test_only_the_user_reaches_the_gates_side_of_the_door(door):
    own = ModelGateDoor.socket_path(door.behind_folder, MODEL_PORT)
    assert stat.S_IMODE(own.stat().st_mode) == 0o600


def test_a_client_at_the_door_is_never_taken_for_this_machine(door, monkeypatch):
    seen = []
    real = ModelGateService.answer_node_route

    async def look(self, writer, method, path):
        seen.append((writer.get_extra_info("peername")[0], writer.get_extra_info("ssl_object")))
        return await real(self, writer, method, path)

    monkeypatch.setattr(ModelGateService, "answer_node_route", look)
    forged = "X-Ragon-Peer: 127.0.0.1\r\nX-Forwarded-For: 127.0.0.1\r\n"
    door.ask("/v1/models", forged)
    assert seen and all(peer == door.address and tls for peer, tls in seen)


# -- nothing is held back -----------------------------------------------------------------------------


def test_an_answer_streams_as_it_is_written(door):
    with door.connect() as link:
        link.sendall(f"GET /slow HTTP/1.1\r\nHost: {HOST}\r\n\r\n".encode())
        data = b""
        while b"data: one" not in data:
            data += link.recv(1 << 16)
        assert b"data: two" not in data
        door.behind.release.set()
        while chunk := link.recv(1 << 16):
            data += chunk
        assert data.endswith(b"data: two\n\n")


def test_a_web_socket_carries_both_ways(door):
    with door.connect() as link:
        link.sendall(
            f"GET /ws HTTP/1.1\r\nHost: {HOST}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\n".encode()
        )
        assert b"101" in link.recv(1 << 16)
        for word in (b"first", b"second"):
            link.sendall(word)
            assert link.recv(1 << 16) == word
    assert b"Connection: Upgrade" in door.behind.seen[-1][2]


def test_large_bodies_pass_both_ways_and_an_early_refusal_arrives(door):
    size = f"Content-Length: {BIG}\r\n"
    assert door.ask("/upload", size, b"u" * BIG, "POST") == (200, str(BIG).encode())
    status, body = door.ask("/large")
    assert (status, len(body)) == (200, BIG)
    # Again and again: whether the answer or the closed upload is seen first is a race.
    for _ in range(20):
        with door.connect() as link:
            link.sendall(f"POST /refused HTTP/1.1\r\nHost: {HOST}\r\n{size}\r\n".encode())
            with contextlib.suppress(OSError):
                link.sendall(b"u" * (1 << 20))
            data = b""
            while b"too large" not in data:
                chunk = link.recv(1 << 16)
                assert chunk, "closed before the answer"
                data += chunk
    # The door still takes what such a client sends: a closed connection would cost it the answer.
    with door.connect() as link:
        link.sendall(f"POST /refused HTTP/1.1\r\nHost: {HOST}\r\n{size}\r\n".encode())
        assert b" 413 " in link.recv(1 << 16)
        for _ in range(5):
            time.sleep(0.05)
            link.sendall(b"u" * (1 << 16))


def test_an_answer_ends_when_it_is_complete(door):
    """No waiting for a client that has sent all it had to."""
    door.ask("/")
    started = time.monotonic()
    for _ in range(3):
        door.ask("/", "Content-Length: 2\r\n", b"{}", "POST")
    assert time.monotonic() - started < LINGER_S


def test_a_client_that_leaves_ends_the_answer(door):
    with door.connect() as link:
        link.sendall(f"GET /held HTTP/1.1\r\nHost: {HOST}\r\n\r\n".encode())
        while b"held" not in link.recv(1 << 16):
            pass
    assert door.behind.ended.wait(WAIT_S)


# -- when something is missing ------------------------------------------------------------------------


def test_a_side_that_is_down_is_said_and_the_other_serves_on(door):
    door.kept[2].close()
    Path(WEB_SOCKET).expanduser().unlink(missing_ok=True)
    status, body = door.ask("/")
    assert (status, json.loads(body)["error"]["code"]) == (503, "web_down")
    assert door.ask("/v1/models")[0] == 200
    door.kept[1].door.close()
    status, body = door.ask("/v1/models")
    assert (status, json.loads(body)["error"]["code"]) == (503, "model_down")


def test_without_its_certificate_the_door_shows_none_and_takes_a_new_one_at_once(door):
    path = ClusterTls.directory() / "primary.pem"
    kept = path.read_bytes()
    path.unlink()
    with pytest.raises(OSError):
        door.ask("/")
    path.write_bytes(kept)
    assert door.ask("/")[0] == 200


def test_a_machine_that_follows_another_primary_has_no_door(door):
    NodeSettings.write_value("primary", "99999999-2222-4333-8444-555555555555")
    with door.connect() as link:
        link.sendall(f"GET / HTTP/1.1\r\nHost: {HOST}\r\n\r\n".encode())
        assert link.recv(1 << 16) == b""


def test_what_is_no_request_is_refused(door):
    with door.connect() as link:
        link.sendall(b"hello\r\n\r\n")
        assert door.read(link)[0] == 400
    with door.connect() as link, contextlib.suppress(OSError):
        link.sendall(b"GET / HTTP/1.1\r\nX: " + b"x" * (model_gate_service.HEAD_LIMIT + 10))
        assert door.read(link)[0] == 431


# -- who answers what ---------------------------------------------------------------------------------


def test_every_route_of_the_page_and_of_the_gate_goes_to_one_of_them():
    """A page's route that a gate's prefix covers has to be named here, with who answers it."""
    source = REPO / "ragon-rs/web/src"
    routes = set()
    for path in source.rglob("*.rs"):
        # Up to the file's own tests, which have routers of their own.
        text = path.read_text().split("#[cfg(test)]\nmod tests")[0]
        routes |= set(re.findall(r'\.route\(\s*"(/[^"]*)"', text))
    assert {"/", "/signin", "/oauth/authorize", "/ragon/v1/{*path}", "/ws"} <= routes
    shared = {route for route in routes if ClusterDoor.for_gate("GET", route, [])}
    assert shared == {
        "/healthz",
        "/oauth/revoke",
        "/oauth/token",
        "/ragon/v1/ca.pem",
        "/ragon/v1/{*path}",
    }
    for path in ("/ragon/v1/export/x", "/oauth/authorize", "/v1x", "/", "/ws", "/api/threads"):
        assert not ClusterDoor.for_gate("GET", path, []), path
    for path in ("/v1/chat/completions", "/ragon/v1/enroll", "/.well-known/jwks.json", "/metrics"):
        assert ClusterDoor.for_gate("POST", path, []), path
    upgrade = [(b"upgrade", b"websocket")]
    assert ClusterDoor.for_gate("GET", "/", upgrade)
    assert not ClusterDoor.for_gate("GET", "/ws", upgrade)


def test_the_gate_takes_nothing_but_the_doors_line():
    line = ModelGateDoor.greeting(("192.168.1.9", 5), ("192.168.1.2", 443), "ab" * 32)
    known = ModelGateDoor.parse(line)
    assert known["peername"] == ("192.168.1.9", 5) and known["sockname"] == ("192.168.1.2", 443)
    for bad in (b"GET / HTTP/1.1\r\n", line.replace(b"/1", b"/2"), line.replace(b"ab", b"zz"), b""):
        assert ModelGateDoor.parse(bad) is None
    assert ClusterDoor.address(("::ffff:192.168.1.9", 5, 0, 0)) == ("192.168.1.9", 5)
    assert ClusterDoor.address(("fe80::1%eth0", 5, 0, 2)) == ("fe80::1", 5)


# -- the old model port -------------------------------------------------------------------------------


def reach(address, port):
    """Whether a client of its own is answered there; what else happens is a refused connection."""
    done = subprocess.run(
        [sys.executable, "-c", REACH, address, str(port)],
        capture_output=True,
        text=True,
        check=False,
        timeout=WAIT_S,
    )
    assert done.returncode == 0 or "ConnectionRefusedError" in done.stderr, done.stderr
    return done.returncode == 0 and int(done.stdout) > 0


def test_the_closed_model_port_refuses_the_network_and_serves_this_machine(tmp_path, monkeypatch):
    monkeypatch.setattr(ModelGateDoor, "docker_gateways", staticmethod(dict))
    address, loop = lan_address(), Loop()
    try:
        for closed in (False, True):
            if closed:
                NodeSettings.write_value("model_port_local", True)
            command = ModelGate.run_command(0, "image")
            listen = command[command.index("--listen") + 1].rsplit(":", 1)[0]
            assert ("--local-only" in command) is closed
            gate = ModelGateService((listen, 0), ("127.0.0.1", 9), str(tmp_path))
            gate.local_only = closed
            port = loop.run(gate.start())
            assert reach("127.0.0.1", port)
            assert reach(address, port) is not closed
    finally:
        loop.stop()


def test_this_machines_containers_still_reach_the_closed_port(tmp_path, monkeypatch):
    """127.0.0.2 stands in for a Docker gateway; a caller from outside its network is closed."""
    found = {"127.0.0.2": "127.0.0.2/255.255.255.0"}
    monkeypatch.setattr(ModelGateDoor, "docker_gateways", staticmethod(lambda: found))
    loop = Loop()
    try:
        gate = ModelGateService(("127.0.0.1", 0), ("127.0.0.1", 9), str(tmp_path))
        gate.local_only = True
        port = loop.run(gate.start())
        until = time.monotonic() + WAIT_S
        while not reach("127.0.0.2", port) and time.monotonic() < until:
            time.sleep(0.05)
        assert reach("127.0.0.2", port)
    finally:
        loop.stop()

    class Caller:
        closed = False

        def get_extra_info(self, _name):
            return ("192.168.1.9", 5)

        def close(self):
            self.closed = True

    async def never(_reader, _writer):
        raise AssertionError("served")

    caller = Caller()
    asyncio.run(ModelGateDoor.only_from("172.17.0.1/255.255.0.0", never)(None, caller))
    assert caller.closed


def test_the_model_port_is_closed_only_while_the_door_answers(monkeypatch, capsys):
    restarted = []
    answers = iter(["no door", None, "gone", "gone", None, None])
    monkeypatch.setattr(ClusterDoorSetup, "problem", classmethod(lambda cls: next(answers)))
    monkeypatch.setattr("dreamference.node.cluster_door_setup.ANSWER_S", 0)
    monkeypatch.setattr(NodeAdvertiser, "model_port", classmethod(lambda cls: MODEL_PORT))
    monkeypatch.setattr(
        ModelGate,
        "restart",
        classmethod(lambda cls, port: restarted.append((port, cls.local_only())) or True),
    )
    assert ClusterDoorSetup.close_model_port() == 1
    assert restarted == [] and not ModelGate.local_only()
    # The gate does not come back behind the door: the port opens again.
    assert ClusterDoorSetup.close_model_port() == 1
    assert restarted == [(MODEL_PORT, True), (MODEL_PORT, False)] and not ModelGate.local_only()
    restarted.clear()
    next(answers)
    monkeypatch.setattr(ClusterDoorSetup, "problem", classmethod(lambda cls: None))
    assert ClusterDoorSetup.close_model_port() == 0
    assert restarted == [(MODEL_PORT, True)] and ModelGate.local_only()
    assert ModelGate.public_address() == "127.0.0.1"
    assert "clients use the door" in capsys.readouterr().out
    NodeSettings.write_value("primary", "99999999-2222-4333-8444-555555555555")
    assert ClusterDoorSetup.close_model_port() == 1


# -- the administrator's step -------------------------------------------------------------------------


def test_the_units_run_the_door_as_the_user_and_only_the_socket_is_roots():
    texts = ClusterDoorSetup.units("ann")
    assert "ListenStream=443\n" in texts[SOCKET_UNIT]
    service = texts[SERVICE_UNIT]
    assert "\nUser=ann\n" in service and "root" not in service.lower()
    assert f'ExecStart="{sys.executable}" -P -m dreamference.node.cluster_door\n' in service
    # The authority signs through sudo's one rule for the helper, which this would take away.
    assert "NoNewPrivileges" not in service
    with pytest.raises(ValueError, match="unit file"):
        ClusterDoorSetup.units("ann\nUser=root")


def test_the_step_writes_and_starts_both_units_once(tmp_path, monkeypatch, capsys):
    import pwd

    from dreamference.cli.host_root_helper_cmds import HostRootHelperCommand

    calls = []
    user = pwd.getpwuid(os.getuid()).pw_name

    def systemctl(*words):
        calls.append(words)
        return subprocess.CompletedProcess(words, 0, "active\n", "")

    monkeypatch.setattr(ClusterDoorSetup, "unit_dir", tmp_path)
    monkeypatch.setattr(ClusterDoorSetup, "systemctl", staticmethod(systemctl))
    monkeypatch.setattr(HostRootHelperCommand, "install", classmethod(lambda cls: 0))
    monkeypatch.setenv("SUDO_USER", user)
    assert ClusterDoorSetup.install_as_root() == 1 and calls == []
    assert not ClusterDoorSetup.installed(user)
    monkeypatch.setattr(os, "geteuid", lambda: 0)
    entry = pwd.getpwnam(user)
    home = os.environ["HOME"]
    monkeypatch.setattr(
        pwd, "getpwnam", lambda name: pwd.struct_passwd((*entry[:5], home, entry[6]))
    )
    assert ClusterDoorSetup.missing(user)
    assert ClusterDoorSetup.install_as_root() == 0
    assert ("enable", SOCKET_UNIT, SERVICE_UNIT) in calls and calls[0] == ("daemon-reload",)
    assert ClusterDoorSetup.installed(user) and not ClusterDoorSetup.missing(user)
    # A machine that follows another primary gets none.
    calls.clear()
    for name in (SOCKET_UNIT, SERVICE_UNIT):
        (tmp_path / name).unlink()
    NodeSettings.write_value("primary", "99999999-2222-4333-8444-555555555555")
    assert ClusterDoorSetup.install_as_root() == 0 and calls == []
    assert not ClusterDoorSetup.missing(user)
    assert "follows another" in capsys.readouterr().out


# -- the name -----------------------------------------------------------------------------------------


class Bus:
    """The network's names, as Avahi keeps them."""

    taken: ClassVar[set] = set()
    published: ClassVar[list] = []

    def __init__(self):
        self.name = None

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def publish(self, name, addresses):
        self.name = (name, dict(addresses))
        Bus.published.append(self.name)
        return "group"

    def state(self, _group):
        return COLLISION if self.name[0] in Bus.taken else ESTABLISHED

    def resolve(self, name):
        return "192.168.1.77" if name in Bus.taken else None

    def close(self):
        if self.name in Bus.published:
            Bus.published.remove(self.name)


def test_the_name_follows_the_address_and_a_taken_one_is_reported(monkeypatch, capsys):
    own = {"192.168.1.2": 2}
    Bus.taken, Bus.published = set(), []
    for module in ("cluster_name", "cluster_name_publisher"):
        monkeypatch.setattr(f"dreamference.node.{module}.AvahiBus", Bus)
    monkeypatch.setattr(Bus, "own_addresses", staticmethod(lambda: dict(own)), raising=False)
    publisher = ClusterNamePublisher()
    publisher.step()
    assert Bus.published == [(HOST, {"192.168.1.2": 2})]
    assert ClusterNamePublisher.read_state()["state"] == "published"
    own.clear()
    own["10.0.0.7"] = 2
    publisher.step()
    assert Bus.published == [(HOST, {"10.0.0.7": 2})]
    ClusterName.set("Office")
    Bus.taken = {"office.local"}
    publisher.step()
    state = ClusterNamePublisher.read_state()
    assert (state["name"], state["state"]) == ("office.local", "taken")
    assert "192.168.1.77" in state["detail"] and Bus.published == []
    assert ClusterName.holder("office") == "192.168.1.77" and ClusterName.holder("free") is None
    with pytest.raises(ValueError, match="usable"):
        ClusterName.set("not a name")
    assert ClusterName.names()[0] == "office.local"
    # The owner reads who holds the name, and the name that still leads here.
    monkeypatch.setattr("socket.gethostname", lambda: "boxa.lan")
    assert ClusterDoorSetup.status() == 1
    printed = capsys.readouterr().out
    assert "no certificates yet" in printed and "192.168.1.77" in printed
    assert "still answers at boxa.local" in printed


def test_avahis_constants_are_its_own():
    assert (ESTABLISHED, COLLISION) == (2, 3)
    assert callable(AvahiBus.own_addresses)
