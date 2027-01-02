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
import signal
import socket
import ssl
import stat
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from types import SimpleNamespace
from typing import ClassVar

import pytest
from conftest import REAL_GATE_PROBE
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

from dreamference.accounts import accounts_store
from dreamference.accounts.accounts_service import AccountsService
from dreamference.config.config_path_resolver import ConfigPathResolver
from dreamference.node import (
    cluster_door,
    cluster_door_setup,
    node_prepare,
    secondary_pairing,
)
from dreamference.node.avahi_bus import COLLISION, ESTABLISHED, AvahiBus
from dreamference.node.cluster_door import LINGER_S, WEB_SOCKET, ClusterDoor
from dreamference.node.cluster_door_setup import SERVICE_UNIT, SOCKET_UNIT, ClusterDoorSetup
from dreamference.node.cluster_name import ClusterName
from dreamference.node.cluster_name_publisher import ClusterNamePublisher
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.join_transport import PAIRING_REQUESTS_PATH, PAIRING_STATUS_PATH
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_certificate import NodeCertificate
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_pairing import NodePairing
from dreamference.node.node_prepare import NodePrepare
from dreamference.node.node_settings import NodeSettings
from dreamference.node.secondary_pairing import SecondaryPairing
from dreamference.remote.remote_settings import RemoteSettings
from dreamference.vllm_server import model_gate, model_gate_service
from dreamference.vllm_server.host_root_helper import HostRootHelper
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_door import ModelGateDoor
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls
from tests.test_absent_tools import programs
from tests.test_cluster_certificates import Authority, authority, primary, pytestmark  # noqa: F401

pwd = pytest.importorskip("pwd")  # else Windows collects no test at all (tracker #2669)
REPO = Path(__file__).resolve().parents[1]
HOST = "ragon.local"
MODEL_PORT = 8000
GATE = "dreamference-gate-8000"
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
# The whole of what the unit runs, signals included; only what looks beyond this machine is left out.
SERVICE = """
import asyncio, os, sys
from pathlib import Path
from dreamference.node import cluster_door
from dreamference.node.cluster_name_publisher import ClusterNamePublisher
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_pairing import NodePairing
os.dup2(int(sys.argv[1]), 3)
os.environ.update(LISTEN_FDS="1", LISTEN_PID=str(os.getpid()))
NodeAdvertiser.model_port = staticmethod(lambda: int(sys.argv[2]))
NodePairing.check_older_pairings = ClusterNamePublisher.run = lambda *_: None
cluster_door.GATE_DIR = Path(sys.argv[3])
asyncio.run(cluster_door.ClusterDoor.run())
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

    async def endless(self, _reader, writer, _seen):
        writer.write(b"HTTP/1.1 200 OK\r\n\r\n")
        while True:
            writer.write(b"x" * (1 << 16))
            await writer.drain()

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
        "/endless": endless,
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
        self.folder, self.home = folder, home
        self.process = self.start(DOOR)
        self.relays = {}

    def start(self, script):
        """Starts a door on the listening socket, which outlives every door as systemd's does."""
        listener = str(self.listener.fileno())
        return subprocess.Popen(
            [sys.executable, "-c", script, listener, "8000", str(self.folder / "g")],
            pass_fds=[self.listener.fileno()],
            env={**os.environ, "HOME": str(self.home), "PYTHONPATH": str(REPO)},
            stderr=self.log,
        )

    def connect(self, address=None, name=HOST, trust=None):
        trust = trust or ClusterTls.directory() / "trust.pem"
        context = ssl.create_default_context(cafile=str(trust))
        raw = socket.create_connection(("127.0.0.1", self.relay(address or self.address)), WAIT_S)
        return context.wrap_socket(raw, server_hostname=name)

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


def test_missing_cluster_trust_answers_and_logs_once(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(ClusterTls, "directory", classmethod(lambda cls: tmp_path))
    service = ClusterDoor(MODEL_PORT)

    async def ask_twice():
        listener = await asyncio.start_server(service.handle, "127.0.0.1", 0)
        async with listener:
            port = listener.sockets[0].getsockname()[1]
            responses = []
            for _ in range(2):
                reader, writer = await asyncio.open_connection("127.0.0.1", port)
                try:
                    writer.write(b"GET / HTTP/1.1\r\nHost: node.local\r\n\r\n")
                    await writer.drain()
                    responses.append(await asyncio.wait_for(reader.read(), WAIT_S))
                finally:
                    writer.close()
                    await writer.wait_closed()
            return responses

    responses = asyncio.run(ask_twice())
    assert all(response.startswith(b"HTTP/1.1 503 ") for response in responses), responses
    assert capsys.readouterr().err.count("cluster authority is unavailable") == 1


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
    # It names the address this certificate covers, for the lines Admin shows.
    with door.connect() as link:
        link.sendall(f"GET /ragon/v1/ca.pem HTTP/1.1\r\nHost: {HOST}\r\n\r\n".encode())
        head = b""
        while chunk := link.recv(1 << 16):
            head += chunk
    assert b"X-Ragon-Lan-Api" not in head
    assert re.search(rb"X-Ragon-Lan-Web: https://[a-z0-9-]+\.local\r\n", head)
    named = digest.strip().partition("=")[2].replace(":", "").lower()
    assert f"X-Ragon-Authority: {named}\r\n".encode() in head
    # On its own port the gate shows its own certificate's, as before.
    assert door.gate.node_info()["ca_fingerprint_sha256"] is None


@pytest.mark.parametrize("address", ["127.0.0.1", "localhost"])
def test_a_machine_asks_to_pair_at_the_door(door, address, monkeypatch, request):
    """#2049, on the wire: the model port refuses, and the door is sent no server name.

    It keeps one name, `localhost`, for the model port's own certificate (#2047), and a relay on this
    machine is reached by it.
    """
    ModelGateTls.ensure(names=["spark-1.local", "localhost"])
    own = NodeIdentity.read()
    info = {"node_id": own, "name": "box", "primary_id": own}
    (door.behind_folder / "node.json").write_text(json.dumps(info))
    switch = ConfigPathResolver.user_path()
    switch.parent.mkdir(parents=True, exist_ok=True)
    switch.write_text("[features]\nnode_pairing_v2 = true\n")
    public = Ed25519PrivateKey.generate().public_key()
    key = public.public_bytes(Encoding.OpenSSH, PublicFormat.OpenSSH).decode()
    monkeypatch.setattr(NodePairing, "ensure_key", lambda: key)
    monkeypatch.setattr(SecondaryPairing, "_host_key", lambda: key)
    closed = socket.socket()
    request.addfinalizer(closed.close)
    closed.bind(("127.0.0.1", 0))
    refusing = closed.getsockname()[1]
    monkeypatch.setattr(secondary_pairing, "DOOR_PORT", door.relay(door.address), raising=False)
    monkeypatch.setattr(secondary_pairing, "DEFAULT_MODEL_PORT", refusing)
    store = accounts_store.AccountsStore(
        accounts_store.AccountsStore.default_path(), primary_name="box"
    )
    accounts = AccountsService.server(AccountsService.build(store), port=0)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()
    door.gate.accounts = accounts.server_address[:2]
    try:
        opened = SecondaryPairing._open("11111111-2222-4333-8444-555555555555", False, address)
        assert not isinstance(opened, int)
        link, _, identity, _ = opened
        assert link.node == own
        assert link.ca_fingerprint == ModelGateTls.fingerprint(ClusterTls.authority_pem().encode())
        receipt = {"receipt": "a" * 64}
        status, answer = link.call("POST", PAIRING_REQUESTS_PATH, {**receipt, **identity})
        assert status == 201 and answer["status"] == "pending", answer
        status, seen = link.call("POST", PAIRING_STATUS_PATH, receipt)
        assert status == 200 and seen["code"] == answer["code"], "one code on both sides"
        assert link.call("DELETE", PAIRING_REQUESTS_PATH, receipt)[0] == 200
    finally:
        accounts.shutdown()
        accounts.server_close()
        store.db.close()


def test_a_client_that_knows_only_the_model_ports_authority_gets_its_proof_at_the_door(door):
    """Tracker #2047: with the model port closed, the door is all that a client from before can reach."""
    own = ModelGateTls.ensure(names=["spark-1.local", "localhost"])

    def ask(path):
        with door.connect(name="localhost", trust=own / "ca.pem") as link:
            link.sendall(f"GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n".encode())
            return door.read(link)

    status, body = ask("/ragon/v1/info")
    assert status == 200 and json.loads(body)["tls"] is True
    assert ask("/ragon/v1/ca.pem") == (200, ClusterTls.authority_pem().encode())
    # For that one name alone: every name of the cluster keeps the cluster's certificate.
    assert door.ask("/ragon/v1/info")[0] == 200
    with pytest.raises(ssl.SSLCertVerificationError):
        door.connect(name="spark-1.local", trust=own / "ca.pem")
    # One that is not there yet costs nobody the door.
    (own / "server.key").unlink()
    with pytest.raises(ssl.SSLCertVerificationError):
        door.connect(name="localhost", trust=own / "ca.pem")
    assert door.ask("/ragon/v1/info")[0] == 200


def test_the_door_proves_this_machine_at_its_own_name_on_the_vpn(door):
    """Tracker #2186: over the VPN a client holds the machine against the model port's authority."""
    node = NodeIdentity.read()
    vpn, other = (
        f"ragon-{one}.netbird.selfhosted" for one in (node, "99999999-2222-4333-8444-555555555555")
    )
    (door.behind_folder / "node.json").write_text(json.dumps({"node_id": node}))
    # The certificate that `ragon-admin remote setup` issues; `other` would be a wrong one.
    own = ModelGateTls.ensure(names=["spark-1.local", "localhost", vpn, other])

    def ask(name, path="/ragon/v1/info"):
        with door.connect(name=name, trust=own / "ca.pem") as link:
            link.sendall(f"GET {path} HTTP/1.1\r\nHost: {name}\r\n\r\n".encode())
            return door.read(link)

    with pytest.raises(ssl.SSLCertVerificationError):
        ask(vpn)  # not enrolled there
    RemoteSettings.write({"dns_name": vpn, "node_peer": True, "overlay_name": vpn})
    status, body = ask(vpn)
    assert status == 200 and json.loads(body)["node_id"] == node
    assert ask(vpn, "/v1/models")[0] == 200
    # That name alone: another machine's, and every name of the cluster, get the cluster's.
    for name in (other, "spark-1.local"):
        with pytest.raises(ssl.SSLCertVerificationError):
            ask(name)
    assert door.ask("/ragon/v1/info")[0] == 200
    # A name that the VPN's management did not confirm is not this machine's.
    RemoteSettings.write({"dns_name": vpn, "node_peer": True, "overlay_name": other})
    with pytest.raises(ssl.SSLCertVerificationError):
        ask(other)


def test_a_client_that_first_met_the_primary_at_the_door_is_given_the_machines_own_authority(door):
    """Tracker #2321: at the model port and over the VPN another authority signed than here."""
    path = "/ragon/v1/machine-ca.pem"
    assert door.ask(path)[0] == 404
    node = NodeIdentity.read()
    vpn = f"ragon-{node}.netbird.selfhosted"
    own = ModelGateTls.ensure(names=["spark-1.local", "localhost", vpn]) / "ca.pem"
    RemoteSettings.write({"dns_name": vpn, "node_peer": True, "overlay_name": vpn})
    status, given = door.ask(path)
    assert status == 200 and given == own.read_bytes() != door.ask("/ragon/v1/ca.pem")[1]
    assert door.ask(path, method="HEAD") == (200, b"")
    # What it was given is what the machine shows at its name on the VPN, and never a key.
    assert b"PRIVATE" not in given
    door.connect(name=vpn, trust=own).close()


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


# -- a restart ----------------------------------------------------------------------------------------


@pytest.fixture
def service(door, monkeypatch):
    """The door as its unit runs it, and `restart` pointed at its process."""
    door.process.terminate()
    door.process.wait(WAIT_S)
    door.process = door.start(SERVICE)
    assert door.ask("/")[0] == 200  # It runs, so it listens for the signal too.

    def systemctl(*words):
        assert words[0] == "show"
        return SimpleNamespace(stdout=f"{door.process.pid}\n")

    monkeypatch.setattr(ClusterDoorSetup, "systemctl", staticmethod(systemctl))
    return door


def restart(service):
    """Restarts the door as `ragon-admin node door` does; returns its exit code and the seconds."""
    # Its parent reaps it, as systemd does; until then its number stays in /proc.
    threading.Thread(target=service.process.wait, daemon=True).start()
    began = time.monotonic()
    ClusterDoorSetup.restart()
    took = time.monotonic() - began
    code = service.process.poll()
    if code is None:
        service.process.kill()
    return code, took


def opened(service, path, more=""):
    """A connection on which the answer of `path` has begun."""
    link = service.connect()
    link.sendall(f"GET {path} HTTP/1.1\r\nHost: {HOST}\r\n{more}\r\n".encode())
    assert link.recv(1 << 16).startswith(b"HTTP/1.1 ")
    return link


@pytest.mark.parametrize("path", ["/slow", "/ws", "/endless"])
def test_a_restart_does_not_wait_for_a_connection_that_stays_open(service, path):
    """A streaming answer, a web socket, and a client that has stopped reading (tracker #2423)."""
    with opened(service, path, "Upgrade: websocket\r\n" if path == "/ws" else ""):
        code, took = restart(service)
        assert code == 0, f"the door still ran after {took:.1f} s"
        assert took < cluster_door.STOP_S + 3
        service.process = service.start(SERVICE)
        assert service.ask("/v1/models")[0] == 200


def test_a_restart_does_not_wait_for_a_client_that_says_nothing(service):
    with socket.create_connection(("127.0.0.1", service.port), WAIT_S):
        time.sleep(0.5)  # The door has taken the connection and waits for its handshake.
        code, took = restart(service)
    assert code == 0 and took < cluster_door.STOP_S


def test_an_idle_door_restarts_at_once(service):
    code, took = restart(service)
    assert code == 0 and took < cluster_door.STOP_S


def test_an_answer_that_ends_in_time_is_whole_and_a_second_signal_changes_nothing(service):
    with opened(service, "/slow") as link:
        service.process.terminate()
        time.sleep(0.5)
        # The door takes no more: who comes now waits for the next one.
        waiting = socket.create_connection(("127.0.0.1", service.port), WAIT_S)
        service.process.terminate()
        time.sleep(0.5)
        assert service.process.poll() is None
        service.behind.release.set()
        rest = b""
        while chunk := link.recv(1 << 16):
            rest += chunk
        assert rest.endswith(b"data: two\n\n")
    assert service.process.wait(WAIT_S) == 0
    service.process = service.start(SERVICE)
    context = ssl.create_default_context(cafile=str(ClusterTls.directory() / "trust.pem"))
    with context.wrap_socket(waiting, server_hostname=HOST) as link:
        link.sendall(f"GET / HTTP/1.1\r\nHost: {HOST}\r\n\r\n".encode())
        assert service.read(link)[0] == 200


def test_a_door_held_by_its_certificate_is_killed(service, monkeypatch):
    """The process waits for a call to the root helper, which may take a minute."""
    service.process.terminate()
    service.process.wait(WAIT_S)
    held = "import time\nfrom dreamference.node.node_certificate import NodeCertificate\n"
    held += "NodeCertificate.ensure_primary = lambda *_: time.sleep(60)\n"
    service.process = service.start(held + SERVICE)
    assert service.ask("/")[0] == 200
    monkeypatch.setattr(cluster_door_setup, "ANSWER_S", 2.0)
    code, _ = restart(service)
    assert code == -signal.SIGKILL


def test_the_door_ends_before_anyone_loses_patience():
    unit = ClusterDoorSetup.units("someone")[SERVICE_UNIT]
    limit = float(re.search(r"^TimeoutStopSec=(\d+)$", unit, re.MULTILINE).group(1))
    assert cluster_door.STOP_S < cluster_door_setup.ANSWER_S < limit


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


@pytest.mark.parametrize("here", [True, False], ids=["primary", "follows another"])
def test_the_doors_start_has_older_pairings_checked_without_waiting_for_them(monkeypatch, here):
    began, release, served = threading.Event(), threading.Event(), []

    def check() -> None:
        began.set()
        release.wait(10)  # a node that says nothing

    async def serve(self, listeners, **_):
        served.append(not release.is_set())

    monkeypatch.setattr(NodePairing, "check_older_pairings", check)
    monkeypatch.setattr(ClusterDoor, "serve", serve)
    monkeypatch.setattr(ClusterDoor, "inherited", staticmethod(list))
    monkeypatch.setattr(ClusterDoor, "open_here", staticmethod(lambda: here))
    monkeypatch.setattr(NodeAdvertiser, "model_port", classmethod(lambda cls: 8000))
    try:
        asyncio.run(ClusterDoor.run())
        assert served == [True] and began.wait(2 if here else 0.2) is here
    finally:
        release.set()


def test_the_page_and_the_gate_get_the_path_the_door_judged(door):
    status, body = door.ask(f"http://{HOST}/%61gain?u=http://x/v1/models")
    assert (status, json.loads(body)["path"]) == (200, "/again?u=http://x/v1/models")
    status, body = door.ask("/v1/%6dodels")
    assert (status, json.loads(body)["path"]) == (200, "/v1/models")
    assert door.ask("ftp://x/again")[0] == 400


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


class Accounts(BaseHTTPRequestHandler):
    """The primary's accounts service: it answers what the forge asks of the sign-in."""

    def answer(self):
        self.rfile.read(int(self.headers.get("Content-Length") or 0))
        body = json.dumps({"asked": self.path}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.answer()

    def do_POST(self):
        self.answer()

    def log_message(self, *_):
        """Says nothing."""


FORGE_AT, OTHER_AT = "127.0.0.2", "127.0.0.3"
ISSUER_NAME = "primary.local"


@pytest.fixture
def closed_gate(tmp_path, monkeypatch):
    """A closed gate with the node's certificate; two loopback networks stand in for bridges.

    No caller counts as loopback, as none of a container does.
    """
    found = {at: f"{at}/255.255.255.0" for at in (FORGE_AT, OTHER_AT)}
    monkeypatch.setattr(ModelGateDoor, "docker_gateways", staticmethod(lambda: found))
    monkeypatch.setattr(ModelGateService, "is_loopback", classmethod(lambda cls, peer: False))
    folder, state = ModelGateTls.ensure(tmp_path / "tls", [ISSUER_NAME]), tmp_path / "gate"
    state.mkdir()
    assert ModelGateTls.stage(folder, state)
    accounts = ThreadingHTTPServer(("127.0.0.1", 0), Accounts)
    threading.Thread(target=accounts.serve_forever, daemon=True).start()
    loop = Loop()
    try:
        gate = ModelGateService(
            ("127.0.0.1", 0),
            ("127.0.0.1", 9),
            str(state),
            accounts=("127.0.0.1", accounts.server_address[1]),
            tls_dir=str(state / "tls"),
        )
        gate.local_only = True
        port = loop.run(gate.start())
        until = time.monotonic() + WAIT_S
        while not all(reach(at, port) for at in found) and time.monotonic() < until:
            time.sleep(0.05)

        def call(at, path, method="GET", tls=True, source="127.0.0.9"):
            """One request of a container: the issuer's name, its certificate checked."""
            with socket.create_connection((at, port), 5, source_address=(source, 0)) as plain:
                trust = ssl.create_default_context(cafile=str(folder / "ca.pem"))
                line = trust.wrap_socket(plain, server_hostname=ISSUER_NAME) if tls else plain
                head = f"{method} {path} HTTP/1.1\r\nHost: {ISSUER_NAME}:{port}\r\n"
                line.sendall(f"{head}Content-Length: 0\r\nConnection: close\r\n\r\n".encode())
                answer = b""
                while chunk := line.recv(65536):
                    answer += chunk
                line.close()
            return int(answer.split(b" ")[1]) if answer else None, answer

        yield SimpleNamespace(call=call, state=state)
    finally:
        loop.stop()
        accounts.shutdown()
        accounts.server_close()


def forge_is_at(state, gateway):
    """What the forge's start leaves for the gate (`ModelGate.write_forge`)."""
    (state / "forge.json").write_text(json.dumps({"gateway": gateway}))


def test_the_forge_reaches_the_https_issuer_through_the_closed_port(closed_gate):
    """Tracker #2463, #2813: the bridge spoke plain HTTP only, and the issuer is an https URL."""
    forge_is_at(closed_gate.state, FORGE_AT)
    for method, path in (
        ("GET", "/.well-known/openid-configuration"),
        ("GET", "/.well-known/jwks.json"),
        ("POST", "/oauth/token"),
        ("GET", "/oauth/userinfo"),
    ):
        status, answer = closed_gate.call(FORGE_AT, path, method)
        assert status == 200 and path.encode() in answer


def test_plain_http_at_a_bridge_is_served_as_before(closed_gate):
    forge_is_at(closed_gate.state, FORGE_AT)
    for at in (FORGE_AT, OTHER_AT):
        assert closed_gate.call(at, "/ragon-gate", tls=False)[0] == 200
        # A credential's way still needs HTTPS.
        assert closed_gate.call(at, "/oauth/token", "POST", tls=False)[0] == 403


def test_only_the_forges_own_bridge_answers_https(closed_gate):
    """Not another network's bridge, not before a forge is named, nor for a caller from outside."""
    refused = (ssl.SSLError, ConnectionError)
    with pytest.raises(refused):
        closed_gate.call(FORGE_AT, "/ragon-gate")
    forge_is_at(closed_gate.state, FORGE_AT)
    assert closed_gate.call(FORGE_AT, "/ragon-gate")[0] == 200
    with pytest.raises(refused):
        closed_gate.call(OTHER_AT, "/ragon-gate")
    with pytest.raises(refused):
        closed_gate.call(FORGE_AT, "/ragon-gate", source="127.0.1.9")
    with contextlib.suppress(ConnectionError):
        assert closed_gate.call(FORGE_AT, "/ragon-gate", tls=False, source="127.0.1.9")[0] is None


class Docker:
    """Docker with one gate: a container answers on the port while it runs and is not broken."""

    def __init__(self, broken=()):
        self.gates = {GATE: {"image": "image-of-before", "args": ["--old"], "up": True}}
        self.broken = set(broken)
        docker = self

        class Answer(BaseHTTPRequestHandler):
            def do_GET(self):
                if docker.answers():
                    body = b'{"gate": "ragon"}'
                    self.send_response(200)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)

            def log_message(self, *_):
                """Says nothing."""

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Answer)
        self.port = self.server.server_address[1]
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def answers(self):
        gate = self.gates.get(GATE)
        return bool(gate and gate["up"] and gate["image"] not in self.broken)

    def run(self, command, **_):
        """Stands in for `subprocess.run`."""
        verb, name = command[1], command[-1]
        code, out = 0, ""
        if verb == "run":
            name = command[command.index("--name") + 1]
            at = command.index("--entrypoint") + 2
            # A gate started closed is the one that breaks.
            image = "closed" if "--local-only" in command else command[at]
            self.gates[name] = {"image": image, "args": command[at + 1 :], "up": True}
        elif verb == "rename":
            self.gates[name] = self.gates.pop(command[2])
        elif verb == "rm":
            self.gates.pop(name, None)
        elif name not in self.gates:
            code = 1
        elif verb == "inspect":
            out = self.gates[name]["image"]
            if ".Args" in command[3]:
                out += " " + json.dumps(self.gates[name]["args"])
        elif verb in ("stop", "start"):
            self.gates[name]["up"] = verb == "start"
        return subprocess.CompletedProcess(command, code, out, "")


@pytest.fixture
def docker(tmp_path, monkeypatch):
    """The gate's container, with everything around `docker` that this machine would do left out."""
    folder = tmp_path / "gate"
    folder.mkdir()
    made = Docker()
    monkeypatch.setattr("dreamference.vllm_server.model_gate.GATE_DIR", folder)
    monkeypatch.setattr("dreamference.vllm_server.model_gate.START_WAIT_S", 0.5)
    monkeypatch.setattr("dreamference.node.cluster_door_setup.ANSWER_S", 0)
    monkeypatch.setattr(
        "dreamference.vllm_server.model_gate.HostMountSources.ensure", lambda command: command
    )
    monkeypatch.setattr(ModelGate, "probe", REAL_GATE_PROBE)
    monkeypatch.setattr(ModelGate, "container_name", classmethod(lambda cls, port: GATE))
    monkeypatch.setattr(ModelGate, "app_server_launcher", classmethod(lambda cls: None))
    monkeypatch.setattr(ModelGate, "start_accounts", classmethod(lambda cls: False))
    monkeypatch.setattr(ModelGate, "start_app_server", classmethod(lambda cls, port: False))
    monkeypatch.setattr(ModelGate, "stage_tls", classmethod(lambda cls: None))
    monkeypatch.setattr(NodeAdvertiser, "model_port", classmethod(lambda cls: made.port))
    monkeypatch.setattr(AvahiBus, "own_addresses", staticmethod(lambda: {"127.0.0.1": 1}))
    monkeypatch.setattr(ClusterDoorSetup, "problem", classmethod(lambda cls: None))
    monkeypatch.setattr(
        ClusterDoorSetup, "name_problem", classmethod(lambda cls: None), raising=False
    )
    monkeypatch.setattr(subprocess, "run", made.run)
    yield made
    made.server.shutdown()
    made.server.server_close()


def test_the_model_port_is_closed_only_while_the_door_answers(docker, monkeypatch, capsys):
    monkeypatch.setattr(ClusterDoorSetup, "problem", classmethod(lambda cls: "no door"))
    assert ClusterDoorSetup.close_model_port() == 1
    assert docker.gates[GATE]["args"] == ["--old"] and not ModelGate.local_only()
    monkeypatch.setattr(ClusterDoorSetup, "problem", classmethod(lambda cls: None))
    assert ClusterDoorSetup.close_model_port() == 0
    assert list(docker.gates) == [GATE] and docker.gates[GATE]["image"] == "closed"
    assert ModelGate.local_only() and ModelGate.public_address() == "127.0.0.1"
    assert "clients use the door" in capsys.readouterr().out
    NodeSettings.write_value("primary", "99999999-2222-4333-8444-555555555555")
    assert ClusterDoorSetup.close_model_port() == 1


@pytest.mark.parametrize("base_only", [True, False])
def test_a_gate_that_read_no_adapter_list_is_replaced_by_one_that_reads_none(docker, base_only):
    """ragon-tracker#2212: the engine stays, so what the gate was told about it stays too."""
    docker.gates[GATE]["args"] = ["--base-only"] if base_only else ["--old"]
    assert ClusterDoorSetup.close_model_port() == 0
    assert "--local-only" in docker.gates[GATE]["args"]
    assert ("--base-only" in docker.gates[GATE]["args"]) is base_only


def test_a_gate_with_a_list_of_its_own_is_replaced_by_one_that_reads_it(docker):
    """ragon-tracker#2016: one from before the lists had ports goes on with the old one."""
    docker.gates[GATE]["args"] = ["--adapter-list", f"adapters-{docker.port}.json"]
    assert ClusterDoorSetup.close_model_port() == 0
    args = docker.gates[GATE]["args"]
    assert args[args.index("--adapter-list") + 1] == f"adapters-{docker.port}.json"


@pytest.mark.parametrize("known", [True, False])
def test_a_gate_from_before_keeps_its_old_list_or_stays(docker, known):
    """ragon-tracker#2211: a list that cannot be read is not taken for none."""
    Path(model_gate.GATE_DIR, "adapters.json").write_text('{"adapters": {}}' if known else "{")
    assert ClusterDoorSetup.close_model_port() == (0 if known else 1)
    args = docker.gates[GATE]["args"]
    assert "--adapter-list" not in args and "--base-only" not in args
    assert (args == ["--old"]) is not known and docker.answers()


def test_closing_the_model_port_restarts_the_forge_that_asked_it(docker, monkeypatch):
    """Tracker #2463: the forge of this machine asks the issuer at an address fixed at its start."""
    from dreamference.forge.forge_service import ForgeService

    seen = []
    monkeypatch.setattr(
        ForgeService, "rebind", classmethod(lambda cls: seen.append(ModelGate.local_only()) or True)
    )
    assert ClusterDoorSetup.close_model_port() == 0
    assert seen == [True]


@pytest.mark.parametrize("fault", ["the new gate", "the door behind it"])
def test_a_gate_that_does_not_start_closed_gives_way_to_the_one_before(
    docker, monkeypatch, capsys, fault
):
    """Its image, its arguments and its code come back, and the port answers before it is said."""
    code = Path(model_gate.GATE_DIR, "model_gate_service.py")
    code.write_text("the code of before")
    if fault == "the new gate":
        docker.broken = {"closed"}
    else:
        asked = iter([None])
        monkeypatch.setattr(
            ClusterDoorSetup, "problem", classmethod(lambda cls: next(asked, "it answered 503"))
        )
    assert ClusterDoorSetup.close_model_port() == 1
    assert docker.answers()
    assert docker.gates == {GATE: {"image": "image-of-before", "args": ["--old"], "up": True}}
    assert code.read_text() == "the code of before"
    assert not ModelGate.local_only()
    assert "answers on port" in capsys.readouterr().out


def test_a_config_that_cannot_be_read_leaves_the_gate_from_before(docker):
    """It may ask for a credential on every request, so no new gate starts (ragon-tracker#2215)."""
    config = Path.home() / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_bytes(b"# caf\xe9\n[node]\nauth_enforce = true\n")
    with pytest.raises(SystemExit, match="cannot be read"):
        ClusterDoorSetup.close_model_port()
    assert docker.answers()
    assert docker.gates == {GATE: {"image": "image-of-before", "args": ["--old"], "up": True}}
    assert not ModelGate.local_only()


def test_a_port_that_stays_dead_is_not_called_open(docker, capsys):
    docker.broken = {"closed", "image-of-before"}
    assert ClusterDoorSetup.close_model_port() == 1
    said = capsys.readouterr().out
    assert "does not answer" in said and "server start" in said and "again.\n" in said
    assert "answers on port" not in said


# -- the administrator's step -------------------------------------------------------------------------


def test_the_units_run_the_door_as_the_user_and_only_the_socket_is_roots():
    texts = ClusterDoorSetup.units("ann")
    assert "ListenStream=443\n" in texts[SOCKET_UNIT]
    service = texts[SERVICE_UNIT]
    # The interpreter's path may hold the word, from the folder it is installed in (tracker #4270).
    assert "\nUser=ann\n" in service
    assert "root" not in service.replace(sys.executable, "<python>").lower()
    assert f'ExecStart="{sys.executable}" -P -m dreamference.node.cluster_door\n' in service
    # The authority signs through sudo's one rule for the helper, which this would take away.
    assert "NoNewPrivileges" not in service
    with pytest.raises(ValueError, match="unit file"):
        ClusterDoorSetup.units("ann\nUser=root")


def test_the_unit_check_passes_from_a_folder_named_for_root(monkeypatch):
    monkeypatch.setattr(sys, "executable", "/srv/bugs-rootstep-1/bin/python")

    test_the_units_run_the_door_as_the_user_and_only_the_socket_is_roots()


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
    monkeypatch.setattr(ClusterDoorSetup, "helper_outdated", staticmethod(lambda: False))
    assert ClusterDoorSetup.missing(user)
    assert ClusterDoorSetup.install_as_root() == 0
    assert calls[:2] == [("is-active", SOCKET_UNIT), ("daemon-reload",)]
    # Enabled only once it runs: see the next test.
    assert calls[-1] == ("enable", SOCKET_UNIT, SERVICE_UNIT)
    assert ClusterDoorSetup.installed(user) and not ClusterDoorSetup.missing(user)
    # A machine that follows another primary gets none.
    calls.clear()
    for name in (SOCKET_UNIT, SERVICE_UNIT):
        (tmp_path / name).unlink()
    NodeSettings.write_value("primary", "99999999-2222-4333-8444-555555555555")
    assert ClusterDoorSetup.install_as_root() == 0 and calls == []
    assert not ClusterDoorSetup.missing(user)
    assert "follows another" in capsys.readouterr().out


@pytest.mark.parametrize("failing", ["start", "restart"])
def test_a_door_that_cannot_start_leaves_nothing_for_the_next_boot(
    tmp_path, monkeypatch, capsys, failing
):
    """Enabled, its socket would take 443 at the next boot from the web server that has it now."""
    import pwd

    from dreamference.cli.host_root_helper_cmds import HostRootHelperCommand

    enabled = set()

    def systemctl(*words):
        if words[0] == "enable":
            enabled.update(words[1:])
        if words[0] == "disable":
            enabled.difference_update(words[1:])
        return subprocess.CompletedProcess(words, int(words[0] == failing), "", "in use")

    entry = pwd.getpwuid(os.getuid())
    home = os.environ["HOME"]
    monkeypatch.setattr(ClusterDoorSetup, "unit_dir", tmp_path)
    monkeypatch.setattr(ClusterDoorSetup, "systemctl", staticmethod(systemctl))
    monkeypatch.setattr(HostRootHelperCommand, "install", classmethod(lambda cls: 0))
    monkeypatch.setenv("SUDO_USER", entry.pw_name)
    monkeypatch.setattr(os, "geteuid", lambda: 0)
    monkeypatch.setattr(
        pwd, "getpwnam", lambda name: pwd.struct_passwd((*entry[:5], home, entry[6]))
    )
    assert ClusterDoorSetup.install_as_root() == 1
    assert enabled == set() and list(tmp_path.iterdir()) == []
    assert ("shows what holds the port" in capsys.readouterr().out) is (failing == "start")


def test_units_without_ragon_do_not_start():
    """After an uninstall without sudo they stay, and must not hold 443 or restart for ever."""
    texts = ClusterDoorSetup.units("ann")
    unit = texts[SOCKET_UNIT].partition("[Unit]")[2].partition("\n\n")[0]
    assert f"\nConditionPathExists={sys.executable}" in unit
    # Measured on systemd 255: only this ends a service with `Restart=always`; with the other
    # condition beside it systemd counts restarts for ever.
    assert f'\nExecCondition=/usr/bin/test -x "{sys.executable}"\n' in texts[SERVICE_UNIT]
    assert "ConditionPathExists" not in texts[SERVICE_UNIT]


def test_the_door_is_removed_with_commands_that_need_nothing_of_ragons(
    tmp_path, monkeypatch, capsys
):
    monkeypatch.setattr(ClusterDoorSetup, "unit_dir", tmp_path)
    assert ClusterDoorSetup.remove() == 0
    (tmp_path / SOCKET_UNIT).write_text("")
    ran, allowed = [], [False]

    def run_privileged(_cls, command, _purpose, yes=False):
        ran.append(command)
        return allowed[0]

    monkeypatch.setattr(NodeAdvertiser, "run_privileged", classmethod(run_privileged))
    NodeSettings.write_value("model_port_local", True)
    assert ClusterDoorSetup.remove(yes=True) == 1
    assert "sudo systemctl disable --now" in capsys.readouterr().out and ModelGate.local_only()
    ran.clear()
    allowed[0] = True
    assert ClusterDoorSetup.remove() == 0
    assert not ModelGate.local_only()
    assert not any(sys.prefix in word or "python" in word for words in ran for word in words)
    # The uninstaller names the same commands, for when it could not run them.
    monkeypatch.undo()
    source = (REPO / "ragon-rs/src/uninstall.rs").read_text()
    by_hand = re.search(r'DOOR_BY_HAND: &str = "([^"]+)"', source)[1]
    assert by_hand == " && ".join("sudo " + " ".join(w) for w in ClusterDoorSetup.removal())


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
        if name in Bus.taken:
            return "192.168.1.77"
        return next((address for held, at in Bus.published if held == name for address in at), None)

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
    assert "still answers at https://boxa.local" in printed


@pytest.fixture
def network(monkeypatch):
    """A network with this machine on it, and the door's looks at it without their waits."""
    Bus.taken, Bus.published = set(), []
    for module in ("cluster_name", "cluster_name_publisher"):
        monkeypatch.setattr(f"dreamference.node.{module}.AvahiBus", Bus)
    monkeypatch.setattr(
        Bus, "own_addresses", staticmethod(lambda: {"192.168.1.2": 2}), raising=False
    )
    monkeypatch.setattr(AvahiBus, "own_addresses", staticmethod(lambda: {"192.168.1.2": 2}))
    return Bus


def until(true):
    """Waits for something to become true; returns whether it did."""
    end = time.monotonic() + WAIT_S
    while not true() and time.monotonic() < end:
        time.sleep(0.02)
    return true()


@pytest.mark.parametrize("starts_as_node", [False, True])
def test_the_name_follows_the_role_in_one_running_door(
    primary,  # noqa: F811
    network,
    monkeypatch,
    starts_as_node,
):
    monkeypatch.setattr("dreamference.node.cluster_name_publisher.CHECK_S", 0.02)
    asked = []
    monkeypatch.setattr("dreamference.node.cluster_door.RETRY_S", 0.02)
    monkeypatch.setattr(
        NodeCertificate, "ensure_primary", classmethod(lambda cls, names: asked.append(names))
    )
    seen = []
    really = ClusterDoor.open_here
    monkeypatch.setattr(
        ClusterDoor, "open_here", staticmethod(lambda: seen.append(really()) or seen[-1])
    )
    other = "99999999-2222-4333-8444-555555555555"
    here = [(HOST, {"192.168.1.2": 2})]
    if starts_as_node:
        NodeSettings.write_value("primary", other)
    loop = Loop()
    try:
        asyncio.run_coroutine_threadsafe(ClusterDoor(MODEL_PORT).serve([]), loop.loop)
        for node in (starts_as_node, not starts_as_node, starts_as_node, not starts_as_node):
            NodeSettings.write_value("primary", other if node else None)
            assert until(lambda node=node: network.published == ([] if node else here)), node
            if node:
                assert until(lambda: ClusterNamePublisher.read_state().get("state") == "waiting")
                seen.clear()
                assert until(lambda: False in seen)  # The door looks at the role on its own clock.
                asked.clear()
            else:
                # It may have had a node's certificate meanwhile.
                assert until(lambda: asked)
    finally:
        loop.stop()
    assert until(lambda: network.published == [])
    assert until(lambda: "not running" in ClusterNamePublisher.read_state().get("detail", ""))


def test_a_join_and_a_leave_between_two_looks_leave_the_door_its_own_authority(
    primary,  # noqa: F811
    monkeypatch,
    tmp_path,
):
    monkeypatch.setenv("PATH", programs(tmp_path / "no-docker", ("docker",)))
    monkeypatch.setattr("dreamference.node.cluster_door.RETRY_S", 0.02)
    looks, asked = [], []
    look = threading.Lock()  # Held here, it keeps the door from looking at its role.
    really, ensure = ClusterDoor.open_here, NodeCertificate.ensure_primary

    def role():
        with look:
            looks.append(really())
            return looks[-1]

    def asks(names):
        asked.append(names)
        return ensure(names)

    monkeypatch.setattr(ClusterDoor, "open_here", staticmethod(role))
    monkeypatch.setattr(NodeCertificate, "ensure_primary", staticmethod(asks))

    def settled():
        """The door has looked again and found nothing to do."""
        before = len(asked), len(looks)
        return until(lambda: len(looks) > before[1] + 3) and len(asked) == before[0]

    other = Authority(tmp_path / "other-cluster")
    trust = other.run("init").stdout
    loop = Loop()
    try:
        asyncio.run_coroutine_threadsafe(
            ClusterDoor(MODEL_PORT).serve([], publish=False), loop.loop
        )
        assert until(settled)
        own = ClusterTls.authority_pem()
        with look:
            NodeSettings.write_value("primary", "99999999-2222-4333-8444-555555555555")
            request = NodeCertificateReceiver.request()
            signed = other.run("sign-node", NodeIdentity.read(), request=request).stdout
            NodeCertificateReceiver.install(signed, trust)
            NodeCertificateReceiver.install("", "")
            NodeSettings.write_value("primary", None)
            assert ClusterTls.authority_pem() in trust
            seen = len(looks)
        assert until(lambda: ClusterTls.authority_pem() == own)
        assert all(looks[seen:]), "the door never saw this machine as a node"
        ClusterTls.primary_client_context()  # The certificate and the trust are of one cluster.
        assert until(settled), "it does not ask the root helper on every look"
    finally:
        loop.stop()


@pytest.mark.parametrize("stale", [True, False])
def test_an_update_of_a_primary_whose_door_runs_refreshes_an_old_root_helper(
    tmp_path, monkeypatch, stale
):
    """#2336: the door units run, so only the services restart, and the helper stays old."""
    helper = tmp_path / "sbin" / "ragon-node-root"
    sudoers_d = tmp_path / "sudoers.d"
    for folder in (helper.parent, sudoers_d):
        folder.mkdir(mode=0o755)
        folder.chmod(0o755)
    monkeypatch.setattr(HostRootHelper, "helper_path", str(helper))
    monkeypatch.setattr(HostRootHelper, "sudoers_path", str(sudoers_d / "ragon-agents"))
    monkeypatch.setattr(HostRootHelper, "root_uid", os.getuid())
    monkeypatch.setattr(HostRootHelper, "root_gid", os.getgid())
    monkeypatch.setattr(HostRootHelper, "trust_root", str(tmp_path))
    monkeypatch.setattr(HostRootHelper, "probe", classmethod(lambda cls: True))
    helper.write_text("#!/bin/sh\n# an earlier build's\n" if stale else HostRootHelper.render())
    helper.chmod(0o755)
    (sudoers_d / "ragon-agents").write_text("")
    asked = []

    def run_privileged(_cls, command, _purpose, yes=False):
        asked.append(command)
        return True

    monkeypatch.setattr(ClusterDoor, "open_here", classmethod(lambda cls: True))
    monkeypatch.setattr(ClusterDoorSetup, "installed", classmethod(lambda cls, user: True))
    monkeypatch.setattr(ClusterDoorSetup, "restart", classmethod(lambda cls: None))
    monkeypatch.setattr(ClusterDoorSetup, "opened", classmethod(lambda cls: 0))
    monkeypatch.setattr(NodeAdvertiser, "avahi_installed", classmethod(lambda cls: True))
    monkeypatch.setattr(NodeAdvertiser, "run_privileged", classmethod(run_privileged))
    assert ClusterDoorSetup.install(yes=True) == 0
    assert asked == ([ClusterDoorSetup.command()] if stale else [])


@pytest.mark.parametrize("fault", ["absent", "no sudoers", "stale", None])
def test_every_way_to_set_up_a_primary_installs_a_helper_it_cannot_use(
    tmp_path, monkeypatch, fault
):
    """#2629: running door units say nothing about a helper that is gone, old or not allowed."""
    from dreamference.node.cluster_role import ClusterRole

    helper = tmp_path / "sbin" / "ragon-node-root"
    sudoers = tmp_path / "sudoers.d" / "ragon-agents"
    for folder in (helper.parent, sudoers.parent):
        folder.mkdir(mode=0o755)
        folder.chmod(0o755)
    monkeypatch.setattr(HostRootHelper, "helper_path", str(helper))
    monkeypatch.setattr(HostRootHelper, "sudoers_path", str(sudoers))
    monkeypatch.setattr(HostRootHelper, "root_uid", os.getuid())
    monkeypatch.setattr(HostRootHelper, "root_gid", os.getgid())
    monkeypatch.setattr(HostRootHelper, "trust_root", str(tmp_path))
    monkeypatch.setattr(
        HostRootHelper, "probe", classmethod(lambda cls: helper.exists() and sudoers.exists())
    )
    if fault != "absent":
        helper.write_text("#!/bin/sh\n" if fault == "stale" else HostRootHelper.render())
        helper.chmod(0o755)
    if fault != "no sudoers":
        sudoers.write_text("")
    # The machine that runs this test may follow a primary itself; its settings must not count.
    entry = pwd.getpwuid(os.getuid())
    home = str(tmp_path / "home")
    monkeypatch.setattr(
        pwd, "getpwnam", lambda name: pwd.struct_passwd((*entry[:5], home, entry[6]))
    )
    installs = []

    def install(cls, *, yes=False, name=None):
        installs.append(name)
        return 0

    monkeypatch.setattr(ClusterDoor, "open_here", classmethod(lambda cls: True))
    monkeypatch.setattr(ClusterDoorSetup, "installed", classmethod(lambda cls, user: True))
    monkeypatch.setattr(ClusterDoorSetup, "restart", classmethod(lambda cls: None))
    monkeypatch.setattr(ClusterDoorSetup, "opened", classmethod(lambda cls: 0))
    monkeypatch.setattr(NodeAdvertiser, "avahi_installed", classmethod(lambda cls: True))
    asked = []
    monkeypatch.setattr(
        NodeAdvertiser,
        "run_privileged",
        classmethod(lambda cls, command, purpose, yes=False: asked.append(command) or True),
    )
    expected = [] if fault is None else [ClusterDoorSetup.command()]
    # `node door --install`
    assert ClusterDoorSetup.install(yes=True) == 0
    assert asked == expected
    # `node prepare`
    assert ClusterDoorSetup.missing(pwd.getpwuid(os.getuid()).pw_name) is (fault is not None)
    # `node primary`
    monkeypatch.setattr(sys, "platform", "linux")
    monkeypatch.setattr(ClusterDoorSetup, "install", classmethod(install))
    assert ClusterRole._open_door(None, yes=True) == 0
    assert installs == ([] if fault is None else [None])


@pytest.mark.parametrize("failing", ["daemon-reload", "restart", "enable", "write"])
def test_a_refresh_that_fails_leaves_the_running_door_in_place(
    tmp_path, monkeypatch, capsys, failing
):
    """#2630: the step that renews the helper of a running primary must not remove its door."""
    from dreamference.cli.host_root_helper_cmds import HostRootHelperCommand

    removed = []
    broken = []
    entry = pwd.getpwuid(os.getuid())
    home = os.environ["HOME"]

    def systemctl(*words):
        if words[0] == "disable":
            removed.append(words)
        failed = bool(broken) and words[0] == failing
        return subprocess.CompletedProcess(words, int(failed), "active\n", "boom")

    monkeypatch.setattr(ClusterDoorSetup, "unit_dir", tmp_path)
    monkeypatch.setattr(ClusterDoorSetup, "systemctl", staticmethod(systemctl))
    monkeypatch.setattr(HostRootHelperCommand, "install", classmethod(lambda cls: 0))
    monkeypatch.setenv("SUDO_USER", entry.pw_name)
    monkeypatch.setattr(os, "geteuid", lambda: 0)
    monkeypatch.setattr(
        pwd, "getpwnam", lambda name: pwd.struct_passwd((*entry[:5], home, entry[6]))
    )
    assert ClusterDoorSetup.install_as_root() == 0
    broken.append(True)
    if failing == "write":
        (tmp_path / f".{SOCKET_UNIT}.tmp").mkdir()
    assert ClusterDoorSetup.install_as_root() == 1
    assert removed == []
    assert {SOCKET_UNIT, SERVICE_UNIT} <= {path.name for path in tmp_path.iterdir()}


def test_install_and_the_closing_step_need_the_name_on_the_network(network, monkeypatch, capsys):
    """The door of this machine answers in every case; where the name leads is what differs."""
    monkeypatch.setattr(ClusterDoorSetup, "helper_outdated", staticmethod(lambda: False))
    monkeypatch.setattr(ClusterDoorSetup, "problem", classmethod(lambda cls, path="": None))
    monkeypatch.setattr(ClusterDoorSetup, "installed", classmethod(lambda cls, user: True))
    monkeypatch.setattr(ClusterDoorSetup, "restart", classmethod(lambda cls: None))
    monkeypatch.setattr(NodeAdvertiser, "avahi_installed", classmethod(lambda cls: True))
    monkeypatch.setattr("dreamference.node.cluster_door_setup.NAME_S", 0, raising=False)
    monkeypatch.setattr("socket.gethostname", lambda: "boxa")
    publisher = ClusterNamePublisher()
    network.taken = {HOST}
    publisher.step()
    assert ClusterDoorSetup.install(yes=True) == 3
    said = capsys.readouterr().out
    assert "is taken" in said and "192.168.1.77" in said and "--name <name>" in said
    assert "https://boxa.local" in said and "✅" not in said
    assert ClusterDoorSetup.close_model_port() == 1
    assert "192.168.1.77" in capsys.readouterr().out and not ModelGate.local_only()
    # What an earlier door wrote is not believed once the network leads elsewhere, or nowhere.
    publisher.report(HOST, "published")
    assert ClusterDoorSetup.install(yes=True) == 1
    network.taken = set()
    assert ClusterDoorSetup.install(yes=True) == 1
    assert "not on the network" in capsys.readouterr().out
    assert ClusterDoorSetup.install(yes=True, name="not a name") == 3
    ClusterName.set("office")
    publisher.step()
    model_gate.GATE_DIR.mkdir(parents=True, exist_ok=True)
    accounts_store.AccountsStore().db.close()
    assert ClusterDoorSetup.install(yes=True, name="office") == 0
    # A node that joins from now on keeps the new name.
    assert json.loads((model_gate.GATE_DIR / "node.json").read_text())["cluster"] == "office"
    assert "https://office.local" in capsys.readouterr().out
    assert ClusterDoorSetup.name_problem() is None


@pytest.mark.parametrize("to_do", [False, True])
def test_node_prepare_does_not_call_a_machine_ready_whose_name_is_taken(
    network, monkeypatch, capsys, to_do
):
    """With the door already set up, and with the run that had something else to do."""
    home = os.environ["HOME"]
    monkeypatch.setattr(node_prepare.os, "geteuid", lambda: 0)
    monkeypatch.setenv("SUDO_USER", "owner")
    monkeypatch.setattr(
        node_prepare, "pwd", SimpleNamespace(getpwnam=lambda name: SimpleNamespace(pw_dir=home))
    )
    step = {"name": "one", "why": "w", "commands": []}
    readings = []
    monkeypatch.setattr(NodePrepare, "steps", classmethod(lambda cls, user: readings.pop(0)))
    monkeypatch.setattr(ClusterDoorSetup, "installed", classmethod(lambda cls, user: True))
    monkeypatch.setattr(ClusterDoorSetup, "problem", classmethod(lambda cls, path="": None))
    monkeypatch.setattr("dreamference.node.cluster_door_setup.NAME_S", 0)
    monkeypatch.setattr("socket.gethostname", lambda: "boxa")
    publisher = ClusterNamePublisher()
    network.taken = {HOST}
    publisher.step()
    readings += [[step], []] if to_do else [[]]
    assert NodePrepare.run() is False
    said = capsys.readouterr().out
    assert "is taken" in said and "192.168.1.77" in said and "--name <name>" in said
    assert "ready for" not in said
    readings += [[step], []] if to_do else [[]]
    assert NodePrepare.exit_status() == 3
    ClusterName.set("office")
    publisher.step()
    readings += [[step], []] if to_do else [[]]
    assert NodePrepare.run() is True
    assert "ready for owner" in capsys.readouterr().out


def test_a_door_without_avahi_is_not_opened(network, monkeypatch, capsys):
    asked = []
    monkeypatch.setattr(NodeAdvertiser, "avahi_installed", classmethod(lambda cls: False))
    monkeypatch.setattr(
        NodeAdvertiser,
        "run_privileged",
        classmethod(lambda cls, command, purpose, yes=False: asked.append(command) or False),
    )
    assert ClusterDoorSetup.install(yes=True) == 1
    assert asked == [["apt-get", "install", "-y", "avahi-daemon"]]
    assert "Without Avahi" in capsys.readouterr().out


def test_avahis_constants_are_its_own():
    assert (ESTABLISHED, COLLISION) == (2, 3)
    assert callable(AvahiBus.own_addresses)
