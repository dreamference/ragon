"""A paired node's model port and search service accept only the primary (FRONTDOOR R35, R36, R58, R59).

A third machine is a client that reaches the gate through its socket for connections of other
machines: the gate reads the client's address there as from its own port.
"""

import asyncio
import base64
import contextlib
import io
import json
import os
import shutil
import socket
import sqlite3
import tempfile
import threading
import urllib.error
from contextlib import closing
from pathlib import Path
from types import SimpleNamespace

import pytest
from conftest import write_python_standin
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from test_model_gate import live, write  # noqa: F401 - fixture

from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.accounts.accounts_service import AccountsService
from dreamference.chat import searxng_sidecar
from dreamference.chat.searxng_sidecar import SearxngSidecar
from dreamference.forge.forge_service import ForgeService
from dreamference.forge.forge_settings import ForgeSettings
from dreamference.node import cluster_upgrade, node_provisioner
from dreamference.node.cluster_door import ClusterDoor
from dreamference.node.cluster_generations import ClusterGenerations
from dreamference.node.cluster_tls import NODE_FILE, PAIRED_FILE, TRUST_FILE, ClusterTls
from dreamference.node.cluster_upgrade import NO_DOOR, ClusterUpgrade
from dreamference.node.node_admin_hop import NodeAdminHop
from dreamference.node.node_admin_runtime import PIN_COMMENT, NodeAdminRuntime
from dreamference.node.node_advertiser import NodeAdvertiser
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_leave import NodeLeave
from dreamference.node.node_primary_only import NodePrimaryOnly
from dreamference.node.node_provisioner import NodeProvisioner
from dreamference.node.node_serve import NodeServe
from dreamference.node.node_service_file import NodeServiceFile
from dreamference.node.node_settings import EVERY_INTERFACE, LOOPBACK, NodeSettings
from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate_door import ModelGateDoor
from dreamference.vllm_server.model_gate_service import ModelGateService

PRIMARY = "11111111-2222-4333-8444-555555555555"
THIRD = "10.0.0.9"
OWN = "10.0.0.2"
REAL_PUBLISHED_ADDRESS = SearxngSidecar.__dict__["published_address"]  # `machine` replaces it
SEEN: list = []


def certificate(folder):
    folder.mkdir(parents=True, exist_ok=True)
    for name in (NODE_FILE, TRUST_FILE):
        (folder / name).write_text("pem")


def gate_state_folder(tmp_path):
    """The folder the gate keeps its state in: the door socket lives under it, so its path must stay short."""
    base = "/tmp" if os.name == "posix" and Path("/tmp").is_dir() else None
    short = Path(tempfile.mkdtemp(prefix="gate-", dir=base))
    return short / "state", short


@pytest.fixture
def gate(tmp_path):
    """A gate over an engine that notes what reaches it, and a way to call it from anywhere."""
    SEEN.clear()
    state, short = gate_state_folder(tmp_path)
    folder = tmp_path / "cluster-tls"
    (state / "runtime").mkdir(parents=True)
    loop = asyncio.new_event_loop()

    async def engine(reader, writer):
        SEEN.append(await reader.readuntil(b"\r\n\r\n"))
        writer.write(b'HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n{"data":[]}')
        await writer.drain()
        writer.close()

    async def start():
        server = await asyncio.start_server(engine, "127.0.0.1", 0)
        made = ModelGateService(("127.0.0.1", 0), server.sockets[0].getsockname()[:2], str(state))
        made.cluster_dir = folder
        return made, await made.start(), server

    service, port, server = loop.run_until_complete(start())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()

    def call(request, peer=None):
        if peer is None:
            client = socket.create_connection(("127.0.0.1", port), timeout=10)
        else:
            client = socket.socket(socket.AF_UNIX)
            client.settimeout(10)
            client.connect(str(ModelGateDoor.socket_path(state, port)))
            client.sendall(ModelGateDoor.greeting((peer, 5), (OWN, port), "ab" * 32))
        with client:
            client.sendall(request)
            answer = b""
            while chunk := client.recv(65536):
                answer += chunk
        head, _, body = answer.partition(b"\r\n\r\n")
        return int(head.split(b" ")[1]), body

    yield SimpleNamespace(call=call, state=state, folder=folder, service=service)

    async def stop():
        server.close()
        service.server.close()
        if service.door is not None:
            service.door.close()

    asyncio.run_coroutine_threadsafe(stop(), loop).result(10)
    loop.call_soon_threadsafe(loop.stop)
    thread.join(10)
    loop.close()
    if short is not None:
        shutil.rmtree(short, ignore_errors=True)


def ask(path, method="GET", *headers):
    lines = [f"{method} {path} HTTP/1.1", "host: node", "connection: close", *headers]
    return "\r\n".join([*lines, "", ""]).encode()


def follows(state, **more):
    record = {"node_id": "n", "name": "beta", "secondary": True, "follows_name": "alpha", **more}
    write(state, "node.json", record)


EVERY_ROUTE = [
    ("GET", "/v1/models"),
    ("POST", "/v1/responses"),
    ("POST", "/v1/chat/completions"),
    ("POST", "/v1/messages"),
    ("GET", "/metrics"),
    ("GET", "/ragon-gate"),
    ("GET", "/healthz"),
    ("GET", "/ragon/v1/version"),
    ("GET", "/ragon/v1/users/me"),
    ("GET", "/ragon/v1/install.sh"),
    ("POST", "/ragon/v1/place"),
    ("GET", "/ragon/v1/control/hosts"),
    ("GET", "/cloud/exec-rendezvous"),
    ("GET", "/"),
    ("DELETE", "/anything"),
]


@pytest.mark.parametrize("signed", [(), ("authorization: Bearer rk-key",)])
@pytest.mark.parametrize(("method", "path"), EVERY_ROUTE)
def test_a_third_machine_is_refused_everywhere_and_told_who_the_primary_is(
    gate, method, path, signed
):
    follows(gate.state)
    certificate(gate.folder)
    status, body = gate.call(ask(path, method, *signed), THIRD)
    assert status == 403
    error = json.loads(body)["error"]
    assert error["code"] == "primary_only"
    assert "alpha" in error["message"]
    assert not SEEN


def test_an_old_client_gets_the_message_also_when_it_sends_a_body(gate):
    follows(gate.state)
    certificate(gate.folder)
    body = json.dumps({"model": "m", "input": "x" * 100_000}).encode()
    request = ask("/v1/responses", "POST", f"content-length: {len(body)}") + body
    status, answer = gate.call(request, THIRD)
    assert status == 403 and "alpha" in json.loads(answer)["error"]["message"]


def test_the_message_names_the_primary_by_its_id_when_no_name_is_known(gate):
    follows(gate.state, follows_name=None, follows=PRIMARY)
    certificate(gate.folder)
    _, body = gate.call(ask("/v1/models"), THIRD)
    assert PRIMARY in json.loads(body)["error"]["message"]


def test_who_the_node_is_stays_readable_so_that_a_client_finds_the_primary(gate):
    follows(gate.state)
    certificate(gate.folder)
    status, body = gate.call(ask("/ragon/v1/info"), THIRD)
    assert status == 200 and json.loads(body)["node_id"] == "n"
    assert gate.call(ask("/ragon/v1/info", "POST"), THIRD)[0] == 403


def test_a_program_on_the_node_itself_is_served(gate):
    follows(gate.state)
    certificate(gate.folder)
    assert gate.call(ask("/v1/models"))[0] == 200
    assert gate.call(ask("/v1/models"), OWN)[0] == 200


def test_a_browser_behind_a_relay_on_the_node_is_not_a_program_of_the_node(gate):
    follows(gate.state)
    certificate(gate.folder)
    assert gate.call(ask("/v1/models", "GET", f"x-ragon-peer: {THIRD}"))[0] == 403
    assert gate.call(ask("/v1/models", "GET", "x-ragon-peer: 127.0.0.1"))[0] == 200


def test_a_container_on_the_node_is_served_and_no_other_private_address(gate, monkeypatch):
    follows(gate.state)
    certificate(gate.folder)
    networks = {"172.17.0.1": "172.17.0.1/255.255.0.0"}
    monkeypatch.setattr(ModelGateDoor, "docker_gateways", staticmethod(lambda: networks))
    assert gate.call(ask("/v1/models"), "172.17.0.5")[0] == 200
    assert gate.call(ask("/v1/models"), "172.18.0.5")[0] == 403


@pytest.mark.parametrize(
    ("record", "paired"),
    [
        ({"secondary": False}, False),  # a single box
        ({"secondary": False, "primary_id": "n"}, True),  # a primary with a certificate left over
        ({"secondary": True}, False),  # paired the old way and not yet again (R57)
    ],
)
@pytest.mark.parametrize("engine_is_local", [True, False])
def test_other_machines_stay_as_they_are(gate, record, paired, engine_is_local, monkeypatch):
    follows(gate.state, **record)
    if paired:
        certificate(gate.folder)
    upstream = gate.service.upstream
    if not engine_is_local:
        open_connection = asyncio.open_connection
        peer_engine = ("engine.example.invalid", upstream[1])
        gate.service.upstream = gate.service.adapters.upstream = peer_engine

        async def open_peer(host, port):
            assert (host, port) == peer_engine
            return await open_connection(*upstream)

        monkeypatch.setattr(asyncio, "open_connection", open_peer)

    assert gate.call(ask("/v1/models"), THIRD)[0] == 200
    requests = [request.split(b" ", 2)[:2] for request in SEEN]
    expected = [[b"GET", b"/v1/models"]]
    if engine_is_local:
        expected.append([b"GET", b"/metrics"])
    assert requests == expected


def test_the_port_closes_at_the_next_request_once_the_node_is_paired(gate):
    follows(gate.state)
    assert gate.call(ask("/v1/models"), THIRD)[0] == 200
    certificate(gate.folder)
    assert gate.call(ask("/v1/models"), THIRD)[0] == 403


def test_the_container_gets_the_folder_that_says_so(monkeypatch):
    built = []

    class Service:
        def __init__(self, *args, **kwargs):
            built.append(self)

        async def serve(self):
            raise KeyboardInterrupt

    from dreamference.vllm_server import model_gate_service

    monkeypatch.setattr(model_gate_service, "ModelGateService", Service)
    command = model_gate.ModelGate.run_command(8000, "image")
    arguments = command[command.index("--listen") :]
    model_gate_service.main([*arguments, "--link", ""])
    assert str(built[0].cluster_dir) == model_gate.CONTAINER_CLUSTER_DIR


# -- the node's own settings, and what a pairing changes --------------------------------------------


@pytest.fixture
def paired():
    """This machine is a node that is shared on the network and paired with a primary."""
    NodeSettings._write({"advertise": True, "auth": None, "primary": PRIMARY})
    certificate(ClusterTls.directory())


def test_the_search_service_of_a_paired_node_is_for_the_node_only(paired):
    assert NodePrimaryOnly.on()
    assert NodeSettings.search_bind_address() == LOOPBACK
    assert f"{LOOPBACK}:8888:8080" in SearxngSidecar.run_command()


def test_an_old_way_member_a_single_box_and_a_primary_keep_their_search(paired):
    (ClusterTls.directory() / NODE_FILE).unlink()
    assert NodeSettings.search_bind_address() == EVERY_INTERFACE
    certificate(ClusterTls.directory())
    for role in ({"primary": None}, {"primary": None, "auth": "primary"}):
        NodeSettings._write(role)
        assert NodeSettings.search_bind_address() == EVERY_INTERFACE


def test_a_paired_node_does_not_advertise_its_search(paired, monkeypatch):
    from dreamference.chat.sidecar_network import SidecarNetwork

    monkeypatch.setattr(SidecarNetwork, "network_mode", classmethod(lambda cls, name: "net"))
    assert NodeAdvertiser.search_port() is None
    (ClusterTls.directory() / NODE_FILE).unlink()
    assert NodeAdvertiser.search_port() == 8888


@pytest.fixture
def machine(monkeypatch, tmp_path):
    """The parts of the machine that a pairing changes: the gate's state, SearXNG, the advert."""
    from dreamference.chat.sidecar_network import SidecarNetwork

    state = tmp_path / "gate"
    state.mkdir()
    seen = SimpleNamespace(state=state, published=EVERY_INTERFACE, started=0, advert=[])
    monkeypatch.setattr(model_gate, "GATE_DIR", state)
    monkeypatch.setattr(SidecarNetwork, "network_mode", classmethod(lambda cls, name: "net"))
    monkeypatch.setattr(
        SearxngSidecar, "published_address", classmethod(lambda cls: seen.published)
    )

    def start(cls, say=None):
        seen.started += 1
        seen.published = NodeSettings.search_bind_address()
        return True

    monkeypatch.setattr(SearxngSidecar, "start", classmethod(start))
    monkeypatch.setattr(
        NodeAdvertiser, "on_searxng_started", classmethod(lambda cls: seen.advert.append(1))
    )
    monkeypatch.setattr(NodeSettings, "primary_name", classmethod(lambda cls, timeout=2: "alpha"))
    return seen


def test_a_pairing_closes_the_ports_and_says_so_once(paired, machine, capsys):
    NodePrimaryOnly.apply()
    record = json.loads((machine.state / "node.json").read_text())
    assert record["secondary"] is True and record["follows_name"] == "alpha"
    assert machine.published == LOOPBACK and machine.started == 1 and machine.advert == [1]
    notice = capsys.readouterr().err
    assert "alpha" in notice and "8888" in notice
    # The search service is on loopback now: the primary does not reach it either.
    assert "its web search (port 8888) accepts only this machine" in notice
    NodePrimaryOnly.apply()  # a renewal of the certificate
    assert machine.started == 1 and capsys.readouterr().err == ""


@pytest.mark.parametrize("published", ["", LOOPBACK])
def test_a_node_whose_search_nobody_reaches_is_told_of_its_model_port(
    paired, machine, capsys, published
):
    machine.published = published
    NodePrimaryOnly.apply()
    notice = capsys.readouterr().err
    assert "alpha" in notice and "model port" in notice and machine.started == 0
    assert ("8888" in notice) is bool(published)
    NodePrimaryOnly.apply()
    assert capsys.readouterr().err == ""


@pytest.mark.parametrize("way", ["the primary detaches it", "its role changes"])
def test_a_node_that_leaves_its_cluster_opens_its_ports_again(
    paired, machine, monkeypatch, capsys, way
):
    NodePrimaryOnly.apply()
    capsys.readouterr()
    if way == "the primary detaches it":
        NodeCertificateReceiver.install("", "")
    else:
        monkeypatch.setattr(AccountsService, "follow_role", classmethod(lambda cls: False))
        NodeSettings._write({"auth": "primary", "primary": None})
        AccountsMigrate.follow_role()
    assert machine.published == EVERY_INTERFACE and machine.started == 2
    assert machine.advert == [1, 1]
    assert "follows_name" not in json.loads((machine.state / "node.json").read_text())
    said = capsys.readouterr().err
    assert "not a node of a cluster any more" in said and "8888" in said
    NodePrimaryOnly.apply()
    assert machine.started == 2 and capsys.readouterr().err == ""


def test_a_search_kept_on_the_machine_is_not_said_to_be_open_again(paired, machine, capsys):
    """Its own settings keep the search on loopback, before the pairing and after it."""
    NodeSettings._write({"advertise": False})
    machine.published = LOOPBACK
    NodePrimaryOnly.apply()
    capsys.readouterr()
    NodeCertificateReceiver.install("", "")
    said = capsys.readouterr().err
    assert "not a node of a cluster any more" in said and "8888" not in said
    assert machine.published == LOOPBACK and machine.started == 0


def test_pairing_retires_a_legacy_mirror_without_restarting_it_on_unpair(
    paired, machine, monkeypatch, capsys
):
    calls = []
    monkeypatch.setattr(ForgeService, "stop_units", classmethod(lambda cls: calls.append("stop")))
    ForgeSettings.update_state(role="mirror", record_node=PRIMARY)
    NodePrimaryOnly.apply()
    assert calls == ["stop"]
    NodeCertificateReceiver.install("", "")
    assert calls == ["stop", "stop"]
    assert ForgeSettings.role() == "mirror"
    assert capsys.readouterr().out == ""


def test_a_search_that_did_not_open_again_is_named_and_tried_again(
    paired, machine, monkeypatch, capsys
):
    NodePrimaryOnly.apply()
    start = SearxngSidecar.start
    monkeypatch.setattr(SearxngSidecar, "start", classmethod(lambda cls, say=None: False))
    capsys.readouterr()
    NodeCertificateReceiver.install("", "")
    said = capsys.readouterr().err
    assert "may still accept only this machine" in said and "ragon-admin searxng start" in said
    monkeypatch.setattr(SearxngSidecar, "start", start)
    NodePrimaryOnly.apply()
    assert machine.published == EVERY_INTERFACE


def test_a_node_with_a_certificate_closes_when_it_starts_to_follow_a_primary(
    paired, machine, monkeypatch
):
    monkeypatch.setattr(AccountsService, "follow_role", classmethod(lambda cls: False))
    AccountsMigrate.follow_role()
    assert machine.published == LOOPBACK


def test_a_machine_that_is_not_locked_is_not_touched(machine, capsys):
    NodeSettings._write({"advertise": True, "auth": None, "primary": PRIMARY})
    NodePrimaryOnly.apply()
    assert machine.started == 0 and capsys.readouterr().err == ""
    assert not (machine.state / "node.json").exists()


def test_a_fault_while_the_ports_close_does_not_undo_the_pairing(
    paired, machine, monkeypatch, capsys
):
    def broken(cls, say=None):
        raise OSError("no docker")

    start = SearxngSidecar.start
    monkeypatch.setattr(SearxngSidecar, "start", classmethod(broken))
    NodePrimaryOnly.apply()
    said = capsys.readouterr().err
    assert "no docker" in said and "ragon-admin searxng start" in said
    assert (machine.state / "node.json").exists()  # the model port is closed all the same
    assert "accept only this machine" not in said  # it is said when all of it is true
    monkeypatch.setattr(SearxngSidecar, "start", start)
    NodePrimaryOnly.apply()  # the next renewal of the certificate
    assert machine.published == LOOPBACK and "8888" in capsys.readouterr().err


def test_an_open_search_that_cannot_be_looked_at_keeps_the_port_step_pending(
    paired, machine, monkeypatch, capsys
):
    """The container still publishes on every interface; only the Docker client is gone."""
    client = {"missing": True}

    def inspect(argv, **_kwargs):
        if client["missing"]:
            raise FileNotFoundError(2, "No such file or directory", argv[0])
        return SimpleNamespace(returncode=0, stdout=f"{machine.published} \n", stderr="")

    monkeypatch.setattr(SearxngSidecar, "published_address", REAL_PUBLISHED_ADDRESS)
    monkeypatch.setattr(searxng_sidecar, "subprocess", SimpleNamespace(run=inspect))
    monkeypatch.setattr(searxng_sidecar, "sys", SimpleNamespace(platform="linux"))
    for _ in range(2):  # a retry does not settle it either
        assert "docker" in (NodePrimaryOnly.apply(reconcile=True) or "")
        said = capsys.readouterr().err
        assert "may still be open to the network" in said and "ragon-admin searxng start" in said
        assert "accept only this machine" not in said
        assert NodeSettings.read_value("ports_closed") is not True
        assert machine.published == EVERY_INTERFACE and machine.started == 0
    client["missing"] = False
    assert NodePrimaryOnly.apply(reconcile=True) is None
    assert machine.published == LOOPBACK and NodeSettings.read_value("ports_closed") is True


# -- the primary's own steps on such a node -----------------------------------------------------------


@pytest.fixture
def provisioner(tmp_path, monkeypatch):
    monkeypatch.setenv("XDG_RUNTIME_DIR", str(tmp_path))
    made = NodeProvisioner(["node-b"], {"user": "owner", "model": "org/model"})
    made.results["node-b"] = {"host": "node-b", "done": [], "paired_record": {"node": "n1"}}
    return made


@pytest.fixture
def locked_node(monkeypatch):
    """`node-b` refuses its public port as a paired node, and answers this primary on the link."""
    asked = []

    def urlopen(request, timeout=None):
        url = getattr(request, "full_url", request)
        asked.append(url)
        body = json.dumps({"error": {"code": "primary_only", "message": "alpha"}}).encode()
        raise urllib.error.HTTPError(url, 403, "Forbidden", {}, io.BytesIO(body))

    class Test:
        speed: object = 40.0

        def report(self, node_id, host, port):
            asked.append(("report", node_id, host, port))
            return SimpleNamespace(state="ok", build="org/model@rev")

        def generation(self, node, floor):
            asked.append(("generation", node.node_id, node.host, node.port))
            if isinstance(self.speed, Exception):
                raise self.speed
            return self.speed

    monkeypatch.setattr(node_provisioner.NodeProvisioner, "urlopen", staticmethod(urlopen))
    monkeypatch.setattr(node_provisioner, "NodeSelfTest", Test)
    return SimpleNamespace(asked=asked, test=Test)


def test_the_primary_checks_a_paired_node_over_the_link(provisioner, locked_node):
    link = model_gate.ModelGate.link_port(8000)
    assert provisioner._served_model("node-b", 8000) == "org/model"
    assert provisioner._verify("node-b", 8000, "org/model") == "ok"
    assert ("report", "n1", "node-b", link) in locked_node.asked
    assert ("generation", "n1", "node-b", link) in locked_node.asked
    assert not [url for url in locked_node.asked if "8888" in str(url)]


def test_a_paired_node_that_gives_no_answer_on_the_link_is_not_verified(provisioner, locked_node):
    locked_node.test.speed = ValueError("a short request got no whole answer")
    assert provisioner._verify("node-b", 8000, "org/model").startswith("failed: ")


# -- a machine of its own that `ragon-admin node add` paired (ragon-tracker #3746) --------------------


def member_key(body, primary, member):
    der = (
        rsa.generate_private_key(65537, 2048)
        .public_key()
        .public_bytes(serialization.Encoding.DER, serialization.PublicFormat.SubjectPublicKeyInfo)
    )
    return f"ssh-ed25519 {body} {PIN_COMMENT}:{primary}:{member}:{base64.b64encode(der).decode()}"


@pytest.fixture
def added(machine, monkeypatch, capsys):
    """What `node add` on the primary leaves on a machine that waited for nobody.

    The steps are the primary's own, in its order: the key with its pin, the first request over that
    key, and the certificate, whose content other tests check.
    """
    monkeypatch.setattr(AccountsService, "systemctl", lambda *_: 0)
    NodeSettings._write({"advertise": True})
    own = NodeIdentity.ensure()
    key = member_key("AAAA", PRIMARY, own)
    tag = NodeServe.key_tag(key)
    assert NodeServe.authorize(key) and NodeServe.serve("info", key_tag=tag) == 0
    assert not NodePrimaryOnly.on(), "without the certificate the pairing is half done"
    assert NodeSettings.search_bind_address() == EVERY_INTERFACE
    certificate(ClusterTls.directory())
    NodePrimaryOnly.apply()
    capsys.readouterr()
    return SimpleNamespace(tag=tag, key=key, own=own)


def shared(gate, machine):
    """The gate reads what this machine writes for it."""
    model_gate.ModelGate.write_node_info()
    (gate.state / "node.json").write_text((machine.state / "node.json").read_text())
    certificate(gate.folder)


def test_a_machine_added_with_node_add_refuses_strangers_on_every_route(gate, machine, added):
    shared(gate, machine)
    for method, path in EVERY_ROUTE:
        status, body = gate.call(ask(path, method), THIRD)
        assert status == 403, f"{method} {path}"
        error = json.loads(body)["error"]
        assert error["code"] == "primary_only" and "alpha" in error["message"]
    assert SEEN == []
    assert machine.published == LOOPBACK, "its web search is for this machine only too"


def test_the_person_at_a_machine_added_with_node_add_keeps_everything(gate, machine, added):
    """It stays a machine with a role of its own: only other machines are sent to the primary."""
    shared(gate, machine)
    for peer in (None, "127.0.0.1", OWN):
        assert gate.call(ask("/v1/models"), peer)[0] == 200, peer
        # Else `ragon` with this machine's own address would leave for the primary.
        assert "follows" not in json.loads(gate.call(ask("/ragon/v1/info"), peer)[1]), peer
    assert json.loads(gate.call(ask("/ragon/v1/info"), THIRD)[1])["follows"] == PRIMARY
    assert NodeSettings.pinned_primary() is None and NodeSettings.primary_unchosen()
    record = json.loads((machine.state / "node.json").read_text())
    assert record["secondary"] is False and record["follows"] is None


def test_a_machine_added_with_node_add_is_no_primary_on_the_network(added):
    assert not ClusterDoor.open_here()
    assert NodeServiceFile.place({"role": ""}, "ready", False) == ("node", None, PRIMARY)


def test_an_update_or_a_first_account_leaves_a_machine_added_with_node_add_closed(
    machine, added, monkeypatch
):
    from dreamference.accounts.accounts_admin import AccountsAdmin
    from dreamference.accounts.accounts_store import AccountsStore

    store = AccountsStore(AccountsStore.default_path())
    store.create_user("alice", "correct horse battery")
    AccountsAdmin._first_account(store)
    AccountsService.first_account(store)
    assert ClusterUpgrade.decide() == NO_DOOR
    assert NodePrimaryOnly.primary() == PRIMARY and not NodeSettings.auth_primary()


@pytest.mark.parametrize("way", ["added again", "updated"])
def test_a_machine_that_an_earlier_build_left_open_is_closed(machine, added, way):
    """It has its certificate, so no new one is sent: the primary only reads the one it holds."""
    NodeSettings.write_value("ports_closed", None)
    (machine.state / "node.json").unlink()
    machine.published = EVERY_INTERFACE
    if way == "updated":
        assert ClusterUpgrade.tell() == 0
    else:
        assert NodeServe.authorize(added.key)
        assert NodeServe.serve("certificate-read", key_tag=added.tag) == 0
    assert machine.published == LOOPBACK
    assert json.loads((machine.state / "node.json").read_text())["follows_name"] == "alpha"


def test_a_removed_machine_is_closed_by_no_pairing_any_more(
    gate, machine, added, monkeypatch, tmp_path
):
    # The published address and restart belong to the fixture. Inspect that same live sidecar.
    tools = tmp_path / "bin"
    tools.mkdir()
    write_python_standin(
        tools,
        "docker",
        "import sys\n"
        "if sys.argv[1:] != ['inspect', 'dreamference-searxng', '--format', '{{.State.Running}}']:\n"
        "    raise SystemExit(1)\n"
        "print('true')",
    )
    monkeypatch.setenv("PATH", str(tools), prepend=os.pathsep)
    with NodeAdminRuntime.pin_lock() as pin:
        NodeLeave.leave(pin, added.tag)
    assert not NodePrimaryOnly.on() and not NodeAdminHop.primary_key_path().exists()
    # A removed machine waits for a primary (OP39); made one itself, it serves clients again.
    assert NodeSettings.unpaired()
    AccountsMigrate.choose_primary(None)
    AccountsMigrate.follow_role()
    assert machine.published == EVERY_INTERFACE and ClusterDoor.open_here()
    (gate.state / "node.json").write_text((machine.state / "node.json").read_text())
    assert gate.call(ask("/v1/models"), THIRD)[0] == 200


@pytest.mark.parametrize("pin", ["Primary-Node: ", "-----BEGIN PUBLIC KEY-----\n"])
def test_a_pin_that_names_nobody_keeps_the_machine_closed(gate, machine, added, pin):
    NodeAdminHop.primary_key_path().write_text(pin)
    assert NodePrimaryOnly.primary() == ""
    NodePrimaryOnly.apply()
    shared(gate, machine)
    assert gate.call(ask("/v1/models"), THIRD)[0] == 403


@pytest.mark.parametrize("before", ["removed", "in use"])
def test_a_certificate_that_cannot_be_written_whole_leaves_the_machine_as_it_was(
    machine, added, monkeypatch, before
):
    folder = ClusterTls.directory()
    if before == "removed":
        NodeCertificateReceiver.remove()  # the trust of that time stays
    NodePrimaryOnly.apply()
    monkeypatch.setattr(NodeCertificateReceiver, "_refuse_older", classmethod(lambda cls, t: None))
    monkeypatch.setattr(
        NodeCertificateReceiver,
        "check",
        classmethod(lambda cls, *_: SimpleNamespace(public_key=lambda: "k")),
    )
    monkeypatch.setattr(
        NodeCertificateReceiver,
        "_load_key",
        staticmethod(lambda pem: SimpleNamespace(public_key=lambda: "k")),
    )
    monkeypatch.setattr(ClusterGenerations, "_fits", staticmethod(lambda _pair, _trust: True))
    monkeypatch.setattr(
        ClusterGenerations, "_newest", classmethod(lambda cls, _home, trust: trust.encode())
    )
    (folder / "node.key").write_text("key")
    write_file = ClusterTls.write

    def full(path, data):
        if path.name == TRUST_FILE:
            raise OSError("No space left on device")
        write_file(path, data)

    monkeypatch.setattr(ClusterTls, "write", staticmethod(full))
    with pytest.raises(OSError, match="No space"):
        NodeCertificateReceiver.install("certificate", "trust")
    assert (folder / "node.key").exists()
    if before == "removed":
        assert not NodePrimaryOnly.on() and not (folder / NODE_FILE).exists()
    else:
        assert NodePrimaryOnly.on() and (folder / NODE_FILE).read_text() == "pem"


@pytest.mark.parametrize("record", [None, "{", "[]"])
def test_a_gate_record_that_cannot_be_read_keeps_a_paired_machine_closed(
    gate, machine, added, record
):
    shared(gate, machine)
    if record is None:
        (gate.state / "node.json").unlink()
    else:
        (gate.state / "node.json").write_text(record)
    status, body = gate.call(ask("/v1/models"), THIRD)
    assert status == 403 and json.loads(body)["error"]["code"] == "primary_only"
    assert gate.call(ask("/v1/models"), "127.0.0.1")[0] == 200


def test_a_machine_without_a_pairing_and_without_a_gate_record_stays_open(gate):
    (gate.state / "node.json").unlink(missing_ok=True)
    assert not gate.folder.is_dir() or not list(gate.folder.iterdir())
    assert gate.call(ask("/v1/models"), THIRD)[0] == 200


@pytest.mark.parametrize("lost", [[NODE_FILE], [TRUST_FILE], [NODE_FILE, TRUST_FILE], ["pin"]])
def test_a_pairing_that_lost_a_file_stays_closed(gate, machine, added, lost):
    """Only leaving the cluster opens a machine; a lost file does not."""
    shared(gate, machine)
    (gate.folder / PAIRED_FILE).write_bytes((ClusterTls.directory() / PAIRED_FILE).read_bytes())
    for name in lost:
        if name == "pin":
            NodeAdminHop.primary_key_path().unlink()
            continue
        (ClusterTls.directory() / name).unlink()
        (gate.folder / name).unlink()
    NodePrimaryOnly.apply()
    assert NodePrimaryOnly.on() and machine.published == LOOPBACK
    (gate.state / "node.json").write_text((machine.state / "node.json").read_text())
    assert gate.call(ask("/v1/models"), THIRD)[0] == 403


@pytest.mark.parametrize("lost_closed", [False, True])
def test_the_primary_that_takes_the_certificate_back_opens_the_machine(machine, added, lost_closed):
    if lost_closed:
        NodeSettings.write_value("ports_closed", None)
    NodeCertificateReceiver.install("", "")
    assert not NodePrimaryOnly.on() and machine.published == EVERY_INTERFACE


@pytest.mark.parametrize("fault", ["the gate's record", "the search"])
def test_a_pairing_whose_ports_did_not_close_is_not_called_done(
    machine, added, monkeypatch, capsys, fault
):
    """The primary reads the answer: it must not take a machine for closed that is open."""
    NodeSettings.write_value("ports_closed", None)
    machine.published = EVERY_INTERFACE

    def broken(*_):
        raise OSError("No space left on device")

    with monkeypatch.context() as patch:
        if fault == "the search":
            patch.setattr(SearxngSidecar, "start", staticmethod(broken))
        else:
            patch.setattr(model_gate.ModelGate, "write_node_info", staticmethod(broken))
        assert NodeServe.serve("certificate-read", key_tag=added.tag) == 1
        said = capsys.readouterr()
        assert "No space left on device" in said.err and "accept only" not in said.err
        assert NodeSettings.read_value("ports_closed") is None
        # One port that stays open is no reason to leave the other open too.
        assert machine.published == (EVERY_INTERFACE if fault == "the search" else LOOPBACK)
    assert NodeServe.serve("certificate-read", key_tag=added.tag) == 0
    assert machine.published == LOOPBACK and NodeSettings.read_value("ports_closed") is True


def test_an_update_makes_a_machine_with_people_the_primary_it_was_to_become(
    machine, added, monkeypatch
):
    """An earlier build paired it, left it open and gave it no role; its people come first."""
    from dreamference.accounts.accounts_store import AccountsStore

    NodeSettings.write_value("ports_closed", None)
    (ClusterTls.directory() / PAIRED_FILE).unlink(missing_ok=True)
    AccountsStore(AccountsStore.default_path()).create_user("alice", "correct horse battery")
    became = []
    monkeypatch.setattr(ClusterUpgrade, "_become_primary", staticmethod(lambda: became.append(1)))
    ClusterUpgrade.decide()
    assert became == [1]


def test_an_update_that_cannot_read_the_accounts_leaves_the_ports_as_they_are(
    machine, added, monkeypatch, capsys
):
    """#4749: its people may make it the primary, so the notice closes nothing before that is known."""
    from dreamference.accounts.accounts_store import AccountsStore

    monkeypatch.setattr(cluster_upgrade, "ACCOUNTS_WAIT_S", 0.2, raising=False)
    NodeSettings.write_value("ports_closed", None)
    (ClusterTls.directory() / PAIRED_FILE).unlink(missing_ok=True)
    machine.published = EVERY_INTERFACE
    path = AccountsStore.default_path()
    AccountsStore(path).create_user("alice", "correct horse battery")
    settings = NodeSettings.path().read_bytes()
    with closing(sqlite3.connect(path, isolation_level=None)) as busy:
        busy.execute("BEGIN EXCLUSIVE")
        for notice in (False, True):
            assert ClusterUpgrade.run(notice=notice) not in (0, NO_DOOR)
            said = capsys.readouterr()
            assert "cannot be read: database is locked" in (said.out if notice else said.err)
    # The accounts are free again, but the role is still not decided.
    assert ClusterUpgrade.run(notice=True) not in (0, NO_DOOR)
    assert "`ragon-admin node upgrade`" in capsys.readouterr().out
    assert machine.published == EVERY_INTERFACE and NodeSettings.path().read_bytes() == settings
    # The next run settles it, and the notice has nothing against a primary that is open.
    assert ClusterUpgrade.run() == 0 and NodeSettings.auth_primary()
    assert ClusterUpgrade.run(notice=True) == 0 and machine.published == EVERY_INTERFACE


def test_a_notice_leaves_the_ports_alone_while_the_settings_cannot_be_read(machine, added, capsys):
    """#4749: broken settings do not say whose machine this is, so its people keep their ports."""
    from dreamference.accounts.accounts_store import AccountsStore

    (ClusterTls.directory() / PAIRED_FILE).unlink(missing_ok=True)
    AccountsStore(AccountsStore.default_path()).create_user("alice", "correct horse battery")
    machine.published = EVERY_INTERFACE
    NodeSettings.path().write_text("{broken")
    assert ClusterUpgrade.run(notice=True) not in (0, NO_DOOR)
    assert "`ragon-admin node upgrade`" in capsys.readouterr().out
    assert machine.published == EVERY_INTERFACE
    assert NodeSettings.path().read_text() == "{broken"


def test_remove_with_lost_pin_keeps_the_pairing_key(added, capsys):
    NodeAdminHop.primary_key_path().unlink()
    assert NodeLeave.serve(io.StringIO("{}"), added.tag) == 1
    assert "did not leave" in capsys.readouterr().err
    assert NodeServe.holds(added.key)
    assert NodePrimaryOnly.on()


@pytest.mark.parametrize(
    "missing",
    [
        None,
        "pin",
        NODE_FILE,
        "node.key",
        TRUST_FILE,
        PAIRED_FILE,
        "service-key",
        "node.json",
        "ports_closed",
        "ssh",
        "wipe-token",
        "unpaired",
    ],
)
@pytest.mark.parametrize("way", ["self", "become", "move"])
def test_a_promoted_node_drops_its_old_pairing(machine, added, monkeypatch, way, missing):
    from dreamference.node.cluster_role import ClusterRole
    from dreamference.node.move_primary import MovePrimary

    pin = NodeAdminHop.primary_key_path()
    from dreamference.node.service_key import ServiceKey

    tls = ClusterTls.directory()
    (tls / "node.key").touch()
    ServiceKey.write("old-pairing")
    if missing is None:
        NodeSettings.set_unpaired()
    NodeServe.issue_wipe_token(added.tag)
    paths = {
        "pin": pin,
        "ssh": NodeServe.authorized_keys(),
        "wipe-token": NodeServe.wipe_tokens(),
        "service-key": ServiceKey.path(),
        "node.json": machine.state / "node.json",
    }
    if missing in {"ports_closed", "unpaired"}:
        NodeSettings.write_value(missing, None)
    elif missing:
        paths.get(missing, tls / missing).unlink()

    if way == "move":
        assert MovePrimary.node_take({})["ok"]
        assert MovePrimary.node_seal({"move": "a" * 16})["ok"]
    elif way == "become":
        monkeypatch.setattr(ClusterRole, "_name_is_free", classmethod(lambda cls, name: True))
        monkeypatch.setattr(ClusterRole, "_open_door", classmethod(lambda cls, name, yes: 0))
        assert ClusterRole.become_primary("test", yes=True) == 0
    else:
        args = SimpleNamespace(primary_self=True, primary_id=None)
        assert AccountsMigrate.run_primary(args) == 0
    assert NodeSettings.auth_primary()
    assert not NodeServe.holds(added.key)
    tokens = NodeServe.wipe_tokens()
    assert not tokens.exists() or added.tag not in tokens.read_text()
    assert not pin.exists()
    for path in NodeLeave.files(PRIMARY):
        if path == ServiceKey.path() and path.exists():
            assert path.read_text().strip() != "old-pairing"
        else:
            assert not path.exists(), path.name
    # The mark may stay: a primary is no waiting node, and one that loses its role waits again, closed.
    assert not NodeSettings.unpaired()
    assert NodeSettings.read_value("ports_closed") is not True
    assert not json.loads((machine.state / "node.json").read_text()).get("secondary")


def test_update_with_a_lost_port_record_keeps_a_closed_member_with_people(machine, added):
    from dreamference.accounts.accounts_store import AccountsStore

    AccountsStore(AccountsStore.default_path()).create_user("member", "correct horse battery")
    NodeSettings.write_value("ports_closed", None)
    assert ClusterUpgrade.decide() == NO_DOOR
    ClusterUpgrade.tell()
    assert NodePrimaryOnly.on() and not NodeSettings.auth_primary()
    assert NodeSettings.read_value("ports_closed") is True


@pytest.mark.parametrize("running", [False, True])
def test_withdrawal_refreshes_the_advertised_role_after_port_record_loss(
    machine, added, monkeypatch, tmp_path, running
):
    path = tmp_path / "node.service"
    monkeypatch.setattr(NodeServiceFile, "service_path", path)
    path.write_text(
        NodeServiceFile.render(8000, added.own, "1", state="ready", role="node", primary=PRIMARY)
    )
    NodeSettings.write_value("ports_closed", None)
    if not running:
        machine.published = ""
    NodeCertificateReceiver.install("", "")
    record = NodeServiceFile.read()
    assert record and record["node"] == added.own
    assert record.get("role") != "node" and "primary" not in record


@pytest.fixture(scope="module")
def primary_ca(tmp_path_factory):
    from dreamference.vllm_server.model_gate_tls import CA_CERT, ModelGateTls

    return (
        ModelGateTls.ensure(tmp_path_factory.mktemp("primary"), ["primary.example"]) / CA_CERT
    ).read_bytes()


@pytest.fixture(params=[False, True], ids=["roleless", "secondary"])
def certified_member(added, request):
    if request.param:
        NodeSettings.set_pinned_primary(PRIMARY)
    return added


@pytest.mark.parametrize(
    "missing",
    [None, "pin", NODE_FILE, "node.key", TRUST_FILE, PAIRED_FILE, "service-key", "ports_closed"],
)
def test_switch_primary_ends_the_certified_pairing(
    machine, certified_member, gate, monkeypatch, primary_ca, missing
):
    from dreamference.accounts.accounts_secondary import AccountsSecondary
    from dreamference.node.service_key import ServiceKey
    from dreamference.vllm_server.model_gate_report import ModelGateReport

    new = "22222222-3333-4444-8555-666666666666"
    added = certified_member
    folder = ClusterTls.directory()
    (folder / "node.key").touch()
    ServiceKey.write("sk-ragon-old")
    old_ca = AccountsSecondary.ca_path(PRIMARY)
    old_ca.parent.mkdir(parents=True, exist_ok=True)
    old_ca.write_bytes(primary_ca)
    NodeServe.issue_wipe_token(added.tag)
    pin = NodeAdminHop.primary_key_path()
    if missing == "ports_closed":
        NodeSettings.write_value(missing, None)
    elif missing:
        {"pin": pin, "service-key": ServiceKey.path()}.get(missing, folder / missing).unlink()

    registered = []

    def register(client, method, route, headers, body):
        assert method == "POST" and route == "/ragon/v1/nodes"
        assert json.loads(body)["node_id"] == added.own
        registered.append(client.node_id)
        return 200, {"key": "sk-ragon-new"}

    monkeypatch.setattr(AccountsSecondary, "ask", register)
    AccountsMigrate.pin({"node": new, "address": "primary.example"}, lambda *_: primary_ca)
    assert registered == [new] and ServiceKey.read() == "sk-ragon-new"
    assert NodeSettings.pinned_primary() == new and not NodeSettings.pairing()
    assert not old_ca.exists() and not pin.exists()
    assert not NodeServe.holds(added.key) and not NodeServe.wipe_tokens().exists()
    assert not any(
        (folder / name).exists() for name in (NODE_FILE, "node.key", TRUST_FILE, PAIRED_FILE)
    )
    assert not NodePrimaryOnly.on() and not NodeSettings.read_value("ports_closed")
    assert machine.published == EVERY_INTERFACE
    (gate.state / "node.json").write_bytes((machine.state / "node.json").read_bytes())
    assert gate.call(ask("/v1/models"))[0] == 200
    report = ModelGateReport(gate.service, ("127.0.0.1", 0), folder)

    async def close_existing_listener():
        report.server = await asyncio.start_server(lambda _, writer: writer.close(), "127.0.0.1", 0)
        listener = report.server
        try:
            assert report.port
            await report.follow()
            assert report.port == 0 and not listener.is_serving()
        finally:
            listener.close()
            await listener.wait_closed()

    asyncio.run(close_existing_listener())
    assert NodeServe.authorize(member_key("BBBB", new, added.own))
    assert NodeAdminRuntime.read_pin(pin)[0] == new


@pytest.mark.parametrize("choice", ["same", "refused", "write failed"])
def test_unsuccessful_or_repeated_primary_change_keeps_the_pairing(
    machine, added, monkeypatch, primary_ca, choice
):
    from dreamference.accounts.accounts_error import AccountsError
    from dreamference.node.service_key import ServiceKey

    NodeSettings.set_pinned_primary(PRIMARY)
    new = "22222222-3333-4444-8555-666666666666"
    entry = {"node": PRIMARY if choice == "same" else new, "address": "primary.example"}
    ServiceKey.write("sk-ragon-old")
    (ClusterTls.directory() / "node.key").touch()
    NodeServe.issue_wipe_token(added.tag)
    paths = [
        *NodeLeave.files(PRIMARY),
        NodeAdminHop.primary_key_path(),
        NodeServe.authorized_keys(),
        NodeServe.wipe_tokens(),
    ]
    before = {p: p.read_bytes() for p in paths if p.is_file()}
    pairing = NodeSettings.pairing()
    if choice == "same":
        AccountsMigrate.pin(entry, lambda *_: primary_ca)
    elif choice == "refused":
        with pytest.raises(AccountsError):
            AccountsMigrate.pin(entry, lambda *_: b"bad certificate")
    else:

        def fail(*args, **kwargs):
            raise OSError("could not save the role")

        monkeypatch.setattr(NodeSettings, "set_pinned_primary", fail)
        with pytest.raises(OSError):
            AccountsMigrate.pin(entry, lambda *_: primary_ca)
    assert pairing and NodeSettings.pairing() == pairing
    assert NodeSettings.pinned_primary() == PRIMARY and NodePrimaryOnly.on()
    assert all(p.read_bytes() == data for p, data in before.items())


def test_primary_change_registers_even_when_the_old_certificate_was_withdrawn(
    machine, added, monkeypatch, primary_ca
):
    from dreamference.accounts.accounts_secondary import AccountsSecondary
    from dreamference.node.service_key import ServiceKey

    NodeSettings.set_pinned_primary(PRIMARY)
    ServiceKey.write("sk-ragon-old")
    NodeCertificateReceiver.install("", "")
    assert not NodePrimaryOnly.on()
    new = "22222222-3333-4444-8555-666666666666"
    registered = []

    def register(client, *_):
        registered.append(client.node_id)
        return 200, {"key": "sk-ragon-new"}

    monkeypatch.setattr(AccountsSecondary, "ask", register)
    AccountsMigrate.pin({"node": new, "address": "primary.example"}, lambda *_: primary_ca)
    assert registered == [new] and ServiceKey.read() == "sk-ragon-new"
    assert not (ClusterTls.directory() / TRUST_FILE).exists()


def interrupt_switch(fault):
    import errno

    if fault == "exit":
        os._exit(73)
    if fault == "delete":
        raise PermissionError(errno.EACCES, "refused delete")
    raise OSError(errno.ENOSPC, "disk full")


@contextlib.contextmanager
def disk_fault_after(monkeypatch, cut, fault="full"):
    """Refuse each new data write after the cutoff, including writes during recovery."""
    import builtins

    real_open, real_os_open, real_replace = io.open, os.open, os.replace
    attempts = 0

    def write(deleting=False):
        nonlocal attempts
        if fault == "delete" and not deleting:
            return
        attempts += 1
        if attempts > cut:
            interrupt_switch(fault)

    def open_file(path, mode="r", *args, **kwargs):
        if "w" in mode or "x" in mode:
            write()
        return real_open(path, mode, *args, **kwargs)

    def open_fd(path, flags, *args, **kwargs):
        if flags & (os.O_WRONLY | os.O_RDWR) and not flags & os.O_APPEND:
            write()
        return real_os_open(path, flags, *args, **kwargs)

    def replace(src, dst, *args, **kwargs):
        write()
        return real_replace(src, dst, *args, **kwargs)

    with monkeypatch.context() as disk:
        install_delete_fault(disk, fault, write)
        disk.setattr(os, "replace", replace)
        disk.setattr(io, "open", open_file)
        disk.setattr(builtins, "open", open_file)
        disk.setattr(os, "open", open_fd)
        yield lambda: attempts > cut


def install_delete_fault(disk, fault, write):
    if fault == "full":
        return
    unlink, chmod = os.unlink, os.chmod

    def delete(path, *args, **kwargs):
        write(deleting=True)
        return unlink(path, *args, **kwargs)

    def set_mode(path, *args, **kwargs):
        write()
        return chmod(path, *args, **kwargs)

    disk.setattr(os, "unlink", delete)
    disk.setattr(os, "chmod", set_mode)


def old_role_files(added, monkeypatch):
    from pathlib import Path

    from dreamference.accounts.accounts_service import UNIT

    unit = AccountsService.unit_dir() / UNIT
    unit.parent.mkdir(parents=True, exist_ok=True)
    unit.write_text("previous unit")
    advert = Path.home() / "node.service"
    monkeypatch.setattr(NodeServiceFile, "service_path", advert)
    advert.write_text(
        NodeServiceFile.render(8000, added.own, "1", state="ready", role="node", primary=PRIMARY)
    )
    return unit, advert


def stored_token_tags():
    try:
        lines = NodeServe.wipe_tokens().read_text().splitlines()
    except FileNotFoundError:
        return set()
    return {line.split()[0] for line in lines}


def assert_membership_retired(added):
    from dreamference.node.service_key import ServiceKey

    assert NodeSettings.read_value("retiring_primary") is None
    assert added.tag not in NodeServe.paired_keys()
    assert added.tag not in stored_token_tags()
    assert not any(path.exists() for path in NodeLeave.files(PRIMARY) if path != ServiceKey.path())
    assert not NodeAdminHop.primary_key_path().exists()
    assert ServiceKey.read() == "sk-ragon-new"


def observe_role_services(monkeypatch):
    calls = []
    for owner, name in [
        (AccountsMigrate, "advertise"),
        (AccountsService, "follow_role"),
        (model_gate.ModelGate, "write_node_info"),
    ]:
        original = getattr(owner, name)

        def observed(*args, original=original, name=name):
            calls.append(name)
            return original(*args)

        monkeypatch.setattr(owner, name, staticmethod(observed))

    return calls


def test_primary_change_with_a_persistently_full_disk(
    machine, added, monkeypatch, primary_ca, tmp_path, capsys
):
    """Start with the same pairing at every cut in the sequence of disk writes."""
    import shutil
    from pathlib import Path

    from dreamference.accounts.accounts_secondary import AccountsSecondary
    from dreamference.node.service_key import ServiceKey

    new = "22222222-3333-4444-8555-666666666666"
    entry = {"node": new, "address": "primary.example", "auth": "primary", "cluster": "new"}
    NodeSettings.set_pinned_primary(PRIMARY)
    ServiceKey.write("sk-ragon-old")
    NodeServe.issue_wipe_token(added.tag)
    old_ca = AccountsSecondary.ca_path(PRIMARY)
    old_ca.parent.mkdir(parents=True, exist_ok=True)
    old_ca.write_bytes(primary_ca)
    paths = [
        *old_role_files(added, monkeypatch),
        *NodeLeave.files(PRIMARY),
        NodeAdminHop.primary_key_path(),
        NodeServe.authorized_keys(),
        NodeServe.wipe_tokens(),
        NodeSettings.path(),
        machine.state / "node.json",
    ]
    before = {p: p.read_bytes() for p in paths if p.is_file()}
    home = Path.home()
    assert home.parent == tmp_path.parent and home.name.startswith("home")
    shutil.copytree(home, tmp_path / "saved")
    monkeypatch.setattr(AccountsSecondary, "ask", lambda *_: (200, {"key": "sk-ragon-new"}))
    calls = observe_role_services(monkeypatch)

    cut = 0
    while True:
        shutil.rmtree(home)
        shutil.copytree(tmp_path / "saved", home)
        (machine.state / "node.json").write_bytes(before[machine.state / "node.json"])
        machine.published = LOOPBACK
        calls.clear()
        with disk_fault_after(monkeypatch, cut) as failed:
            result = AccountsMigrate.pin_named(
                new, added.own, lambda: [entry], lambda *_: primary_ca
            )
        out = capsys.readouterr().out
        if not failed():
            assert result == 0 and ServiceKey.read() == "sk-ragon-new"
            assert (NodeServiceFile.read() or {}).get("primary") == new
            assert json.loads((machine.state / "node.json").read_text())["follows"] == new
            break
        if NodeSettings.pinned_primary() == PRIMARY:
            assert result == 1 and "old pairing" in out.lower()
            assert all(p.is_file() and p.read_bytes() == data for p, data in before.items())
        else:
            assert NodeSettings.pinned_primary() == new
            assert ServiceKey.read() != "sk-ragon-old"
            assert not ServiceKey.path().with_suffix(".tmp").exists()
            assert not (ClusterTls.directory() / TRUST_FILE).exists()
            assert {"advertise", "follow_role", "write_node_info"} <= set(calls)
            assert result == 1 and "ragon-admin" in out
        # Retry on the disk that failed, before starting the next independent cut.
        assert (
            AccountsMigrate.pin_named(new, added.own, lambda: [entry], lambda *_: primary_ca) == 0
        )
        assert_membership_retired(added)
        cut += 1


@pytest.mark.parametrize("same", [False, True])
def test_primary_choice_after_a_request_expired(machine, monkeypatch, primary_ca, same):
    from dreamference.accounts.accounts_secondary import AccountsSecondary
    from dreamference.node.service_key import ServiceKey

    new = PRIMARY if same else "22222222-3333-4444-8555-666666666666"
    NodeIdentity.ensure()
    seen = []

    def register(client, *_):
        seen.append((client.node_id, ServiceKey.read()))
        return 200, {"key": f"sk-ragon-{client.node_id}"}

    monkeypatch.setattr(AccountsSecondary, "ask", register)
    monkeypatch.setattr(AccountsService, "follow_role", lambda: False)
    AccountsMigrate.pin({"node": PRIMARY, "address": "first.example"}, lambda *_: primary_ca)
    trust = ClusterTls.directory() / TRUST_FILE
    trust.parent.mkdir(parents=True, exist_ok=True)
    trust.write_text("former trust")
    assert NodeAdminRuntime.unfollow_without_key(PRIMARY, lambda: not NodeServe.lets_in(PRIMARY))
    assert NodeSettings.pinned_primary() is None
    AccountsMigrate.pin({"node": new, "address": "chosen.example"}, lambda *_: primary_ca)
    assert seen == ([(PRIMARY, None)] if same else [(PRIMARY, None), (new, None)])
    assert ServiceKey.read() == f"sk-ragon-{new}"
    assert trust.exists() is same


def test_switch_records_retirement_with_the_new_role(machine, added, monkeypatch):
    """The first disk image containing the new role also identifies the old pairing."""
    new = "22222222-3333-4444-8555-666666666666"
    NodeSettings.set_pinned_primary(PRIMARY)
    replace = NodeSettings._replace
    committed = []

    def observe(changes):
        result = replace(changes)
        if result.get("primary") == new:
            committed.append(json.loads(NodeSettings.path().read_text()))
        return result

    monkeypatch.setattr(NodeSettings, "_replace", staticmethod(observe))
    NodeAdminRuntime.choose_primary(new)
    record = committed[0]["retiring_primary"]
    assert record["primary"] == PRIMARY and record["certified"] is True
    assert added.tag in record["tags"]
    assert "retiring_primary" not in committed[-1]


@pytest.mark.parametrize("next_choice", ["same", "third", "self", "leave"])
def test_open_retirement_precedes_the_next_role_command(machine, added, monkeypatch, next_choice):
    from dreamference.advisor.stage_stop_error import StageStopError

    new = "22222222-3333-4444-8555-666666666666"
    NodeSettings.set_pinned_primary(PRIMARY)
    keys = NodeServe.authorized_keys()
    keys.write_text(keys.read_text().replace(f" primary={PRIMARY}", ""))
    assert NodeServe.paired_keys()[added.tag] == ""
    with monkeypatch.context() as fault:

        def busy(*args):
            raise StageStopError("stage still running")

        fault.setattr(NodeServe, "stage_ended", staticmethod(busy))
        with pytest.raises(OSError, match=added.tag):
            NodeAdminRuntime.choose_primary(new)
        assert added.tag in NodeSettings.read_value("retiring_primary")["tags"]
        assert added.tag not in stored_token_tags()
        if next_choice == "leave":
            with NodeAdminRuntime.pin_lock() as pin, pytest.raises(OSError, match=added.tag):
                NodeLeave.leave(pin, added.tag)
        else:
            target = {"same": new, "third": PRIMARY, "self": None}[next_choice]
            args = SimpleNamespace(primary_self=target is None, primary_id=target)
            assert (
                AccountsMigrate.run_primary(
                    args, browse=lambda: pytest.fail("browsed before cleanup")
                )
                == 1
            )
        assert NodeSettings.pinned_primary() == new
    # The new pairing's key and token now share the same files as the retiring pairing.
    replacement = member_key("BBBB", new, added.own)
    assert NodeServe.authorize(replacement)
    new_tag = NodeServe.key_tag(replacement)
    assert new_tag in stored_token_tags()
    NodeAdminRuntime.choose_primary(new)
    assert NodeSettings.read_value("retiring_primary") is None
    assert NodeServe.paired_keys() == {new_tag: new}
    assert stored_token_tags() == {new_tag}
    assert NodeAdminRuntime.read_pin(NodeAdminHop.primary_key_path())[0] == new


def interrupted_child(command, monkeypatch, cut):
    pid = os.fork()
    if pid == 0:
        try:
            with disk_fault_after(monkeypatch, cut, "exit"):
                os._exit(command())
        finally:
            os._exit(74)
    code = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
    assert code in (0, 73), (cut, code)
    return code == 73


@pytest.mark.parametrize("fault", ["delete", "exit"])
def test_primary_retirement_resumes_on_the_interrupted_disk(
    machine, added, monkeypatch, tmp_path, primary_ca, fault
):
    import shutil
    from pathlib import Path

    from dreamference.accounts.accounts_secondary import AccountsSecondary
    from dreamference.node.service_key import ServiceKey

    if fault == "exit" and not hasattr(os, "fork"):
        pytest.skip("the interrupted command runs in a child process")
    new = "22222222-3333-4444-8555-666666666666"
    args = SimpleNamespace(primary_self=False, primary_id=new)
    entry = {"node": new, "address": "primary.example", "auth": "primary"}
    NodeSettings.set_pinned_primary(PRIMARY)
    ServiceKey.write("sk-ragon-old")
    old_role_files(added, monkeypatch)
    for path in NodeLeave.files(PRIMARY):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch()
    home = Path.home()
    assert home.parent == tmp_path.parent and home.name.startswith("home")
    initial = tmp_path / "before-switch"
    shutil.copytree(home, initial)
    monkeypatch.setattr(AccountsSecondary, "ask", lambda *_: (200, {"key": "sk-ragon-new"}))

    def command():
        return AccountsMigrate.run_primary(args, lambda: [entry], lambda *_: primary_ca)

    for cut in range(256):
        # Each independent interruption starts at the old role. The retry uses the interrupted HOME.
        shutil.rmtree(home)
        shutil.copytree(initial, home)
        if fault == "exit":
            interrupted = interrupted_child(command, monkeypatch, cut)
        else:
            with disk_fault_after(monkeypatch, cut, fault) as failed:
                result = command()
            interrupted = failed()
            if NodeSettings.read_value("retiring_primary"):
                assert result == 1
        assert command() == 0, (fault, cut)
        assert_membership_retired(added)
        if not interrupted:
            break
    else:
        pytest.fail("the switch never finished")


def test_primary_switch_retries_a_refused_delete_beside_a_replaced_service_key(
    machine, added, monkeypatch, primary_ca, capsys
):
    from pathlib import Path

    from dreamference.accounts.accounts_secondary import AccountsSecondary
    from dreamference.node.service_key import ServiceKey

    new = "22222222-3333-4444-8555-666666666666"
    args = SimpleNamespace(primary_self=False, primary_id=new)

    def browse():
        return [{"node": new, "address": "primary.example", "auth": "primary"}]

    monkeypatch.setattr(AccountsSecondary, "ask", lambda *_: (200, {"key": "sk-ragon-new"}))
    NodeSettings.set_pinned_primary(PRIMARY)
    ServiceKey.write("sk-ragon-old")
    trust = ClusterTls.directory() / TRUST_FILE
    unlink = Path.unlink

    def refuse(path, *args, **kwargs):
        if path in (trust, ServiceKey.path()):
            raise PermissionError("read-only mount")
        return unlink(path, *args, **kwargs)

    with monkeypatch.context() as mount:
        mount.setattr(Path, "unlink", refuse)
        assert AccountsMigrate.run_primary(args, browse, lambda *_: primary_ca) == 1
        assert trust.exists() and not NodeAdminHop.primary_key_path().exists()
        assert added.tag not in NodeServe.paired_keys() and added.tag not in stored_token_tags()
        text = capsys.readouterr().out
        assert PRIMARY in text and added.tag in text and f"node primary {new}" in text
    ServiceKey.write("sk-ragon-intervening")
    assert AccountsMigrate.run_primary(args, browse, lambda *_: primary_ca) == 0
    assert ServiceKey.read() == "sk-ragon-intervening" and not trust.exists()
    assert NodeSettings.read_value("retiring_primary") is None


def test_a_role_only_key_ends_with_the_next_pairing_and_names_nobody_to_follow(added, capsys):
    role_tag = f"probe-role-{added.tag}"
    NodeServe.keep_role_key(PRIMARY)
    NodeServe.keep_role_key(PRIMARY)
    assert list(NodeServe.paired_keys()) == [added.tag, role_tag]
    assert NodeAdminRuntime._primary_from_pairing_keys() == PRIMARY
    assert NodeServe.serve("accounts-role", key_tag=added.tag) == 0
    assert json.loads(capsys.readouterr().out) == {"node": added.own, "number": 0, "former": []}

    NodeServe.revoke_all()
    assert NodeServe.paired_keys() == {role_tag: PRIMARY}
    assert NodeAdminRuntime._primary_from_pairing_keys() == ""
    assert NodeServe.serve("info", key_tag=role_tag) == 2
    assert capsys.readouterr().out == ""

    # sshd takes the first line of a key: a role-only one must not hide the full one.
    assert NodeServe.authorize(added.key)
    assert list(NodeServe.paired_keys()) == [added.tag]

    NodeServe.keep_role_key(PRIMARY)
    assert NodeServe.serve("unpair", key_tag=role_tag) == 0
    assert list(NodeServe.paired_keys()) == [added.tag]


@pytest.mark.parametrize("rejoin", [True, False])
def test_an_explicit_role_choice_ends_the_note_of_a_later_promotion(machine, rejoin):
    from dreamference.accounts.primary_writer import PrimaryWriter

    NodeSettings.write_value("account_writer_replaced_by", PRIMARY)
    NodeSettings.write_value("account_writer_notice", "closed")
    assert PRIMARY in PrimaryWriter.refusal()
    if rejoin:
        NodeSettings.set_pinned_primary(PRIMARY)
    else:
        NodeSettings.set_self_primary()
    assert PrimaryWriter.refusal() == PrimaryWriter.notice() == ""
    assert NodeSettings.read_value("account_writer_replaced_by") is None


def test_primary_choice_reaches_disk_while_pairing_keys_are_locked(machine, added, monkeypatch):
    from concurrent.futures import ThreadPoolExecutor

    from dreamference.node.node_pairing import NodePairing

    new = "node-22222222"
    NodeSettings.set_pinned_primary(PRIMARY)
    attempted = threading.Event()
    lock = NodeServe.keys_lock

    def observed_lock():
        attempted.set()
        return lock()

    late_lines = [
        NodePairing.authorized_line(
            "ssh-ed25519 AAAA", f"node serve-job --key {tag}", primary=owner
        )
        for tag, owner in [("b" * 16, PRIMARY), ("probe-" + "c" * 16, new)]
    ]
    with ThreadPoolExecutor(1) as pool:
        with lock():
            monkeypatch.setattr(NodeServe, "keys_lock", staticmethod(observed_lock))
            choice = pool.submit(NodeAdminRuntime.choose_primary, new)
            assert attempted.wait(10)
            saved = json.loads(NodeSettings.path().read_text())
            assert saved["primary"] == new and added.tag in saved["retiring_primary"]["tags"]
            # The in-flight writer publishes its lines after the unlocked snapshot.
            with NodeServe.authorized_keys().open("a") as keys:
                keys.write("\n".join(late_lines) + "\n")
        assert choice.result(10)
    assert NodeServe.paired_keys() == {"probe-" + "c" * 16: new}
    assert NodeSettings.retirement() is None


@pytest.mark.parametrize(
    "field,value",
    [
        ("primary", None),
        ("primary", []),
        ("tags", "invalid"),
        ("tags", [None]),
        ("certified", "false"),
        ("files", []),
        ("files", {"ca.pem": []}),
        ("files", {"ca.pem": "invalid stamp"}),
    ],
)
def test_malformed_retirement_names_recovery(machine, field, value):
    record = {"primary": PRIMARY, "tags": [], "certified": True, "files": {}}
    if value is None:
        del record[field]
    else:
        record[field] = value
    NodeSettings.write_value("retiring_primary", record)
    with NodeAdminRuntime.pin_lock() as pin, pytest.raises(OSError, match="node primary --self"):
        NodeLeave.finish_retirement(pin)
    assert NodeSettings.retirement() == record


def test_retirement_on_a_primary_names_self_on_retry(machine, added, monkeypatch):
    from dreamference.advisor.stage_stop_error import StageStopError

    def busy(*args):
        raise StageStopError("stage still running")

    monkeypatch.setattr(NodeServe, "stage_ended", staticmethod(busy))
    NodeSettings.set_self_primary()
    NodeSettings.write_value(
        "retiring_primary",
        {
            "primary": PRIMARY,
            "certified": True,
            "tags": [added.tag],
            "files": {},
        },
    )
    with NodeAdminRuntime.pin_lock() as pin, pytest.raises(OSError, match="node primary --self"):
        NodeLeave.finish_retirement(pin)


def test_the_gate_door_socket_fits_the_macos_unix_path_limit(tmp_path):
    # macOS holds 104 bytes in a unix socket path; the state folder must not depend on how long
    # tmp_path is (TMPDIR, xdist, a long test name): hand it one that is far too long (#4145)
    long_tmp = tmp_path / ("deep-" * 20)
    state, short = gate_state_folder(long_tmp)
    try:
        path = ModelGateDoor.socket_path(state, 65535)
        assert len(str(path).encode()) < 104, path
    finally:
        if short is not None:
            shutil.rmtree(short, ignore_errors=True)
