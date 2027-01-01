"""A node reaches its primary's accounts at the door while the model port is closed (tracker #2199).

The door, its certificate and the cluster's authority are the real ones of `test_cluster_door.py`.
Machines that only pretend to be the primary are small TLS servers that record what they are sent.
"""

import contextlib
import http.server
import io
import json
import socket
import socketserver
import ssl
import threading
from types import SimpleNamespace

import pytest

from dreamference.accounts.accounts_migrate import AccountsMigrate
from dreamference.accounts.accounts_secondary import UNREACHABLE, AccountsSecondary
from dreamference.accounts.accounts_service import AccountsService
from dreamference.node import primary_door
from dreamference.node.cluster_authority import ClusterAuthority
from dreamference.node.cluster_tls import ClusterTls
from dreamference.node.emergency import MESSAGES, Emergency
from dreamference.node.move_primary import MovePrimary
from dreamference.node.node_admin_runtime import KEY_TAG, NodeAdminRuntime
from dreamference.node.node_certificate_receiver import NodeCertificateReceiver
from dreamference.node.node_identity import NodeIdentity
from dreamference.node.node_settings import NodeSettings
from dreamference.vllm_server.model_gate_door import ModelGateDoor
from dreamference.vllm_server.model_gate_tls import CA_CERT, SERVER_CERT, SERVER_KEY, ModelGateTls
from tests.test_cluster_door import DOOR, MODEL_PORT, authority, door, primary, pytestmark  # noqa: F401

HOST = "127.0.0.1"
OTHER = "99999999-2222-4333-8444-555555555555"
BEARER = {"authorization": "Bearer k"}


@pytest.fixture
def closed():
    """A port of this machine that refuses every connection and that nothing else can take."""
    with socket.socket() as held:
        held.bind((HOST, 0))
        yield held.getsockname()[1]


@pytest.fixture
def machine():
    """The folder of the model port's own certificate and its authority."""
    return ModelGateTls.ensure(names=["spark-1.local", "localhost"])


# `DOOR` for a machine that is not this one: the node's own settings do not close it.
REMOTE_DOOR = DOOR.replace(
    "door = ClusterDoor", "ClusterDoor.open_here = staticmethod(lambda: True)\ndoor = ClusterDoor"
)


@pytest.fixture
def at_door(door, machine, monkeypatch):  # noqa: F811
    """The primary's real door, where this process looks for one; its accounts answer `me`."""
    own = NodeIdentity.read()
    info = {"node_id": own, "name": "box", "primary_id": own}
    (door.behind_folder / "node.json").write_text(json.dumps(info))
    monkeypatch.setattr(primary_door, "DOOR_PORT", door.port)
    seen = []

    class Accounts(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_args):
            return

        def do_GET(self):
            seen.append((self.path, self.headers["Authorization"]))
            data = json.dumps({"username": "ann", "key": "sk-node"}).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        do_POST = do_GET  # noqa: N815 (the name http.server calls)

    server = http.server.ThreadingHTTPServer((HOST, 0), Accounts)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    door.gate.accounts = server.server_address[:2]
    # The primary is another machine: its door stays open when the node in this home follows it.
    door.process.terminate()
    door.process.wait(10)
    door.process = door.start(REMOTE_DOOR)
    yield seen
    server.shutdown()
    server.server_close()


def pin(pem, node):
    path = AccountsSecondary.ca_path(node)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(pem)
    return path


def advert(node, port):
    return {
        "node": node,
        "name": "box",
        "host": "box.local.",
        "address": HOST,
        "port": str(port),
        "auth": "primary",
    }


@pytest.fixture
def pretender(monkeypatch):
    """Serves the primary's own answers under another certificate; records each request."""
    servers = []

    def start(certificate, key, ca, node):
        info = {
            "node_id": node,
            "primary_id": node,
            "ca_fingerprint_sha256": ModelGateTls.fingerprint(ca),
        }
        seen = []

        class Side(http.server.BaseHTTPRequestHandler):
            def log_message(self, *_args):
                return

            def do_GET(self):
                seen.append((self.path, self.headers["Authorization"]))
                known = {"/ragon/v1/ca.pem": ca, "/ragon/v1/info": json.dumps(info).encode()}
                data = known.get(self.path, b'{"username": "eve"}')
                self.send_response(200)
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        class Server(http.server.ThreadingHTTPServer):
            def handle_error(self, *_args):
                return

        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(certificate, key)
        server = Server((HOST, 0), Side)
        server.socket = context.wrap_socket(
            server.socket, server_side=True, do_handshake_on_connect=False
        )
        threading.Thread(target=server.serve_forever, daemon=True).start()
        servers.append(server)
        monkeypatch.setattr(primary_door, "DOOR_PORT", server.server_address[1])
        return seen

    yield start
    for server in servers:
        server.shutdown()
        server.server_close()


@pytest.mark.parametrize("held", ["machine", "cluster"])
def test_a_follower_asks_the_accounts_at_the_door(at_door, machine, closed, held, monkeypatch):
    """With the model port's authority pinned, and with the cluster's."""
    own = NodeIdentity.read()
    pem = (machine / CA_CERT).read_bytes()
    path = pin(pem if held == "machine" else ClusterTls.authority_pem().encode(), own)
    before = path.read_bytes()
    monkeypatch.setattr(NodeSettings, "pinned_primary", classmethod(lambda cls: own))
    url = AccountsSecondary.gate_url(HOST, closed)
    monkeypatch.setattr(AccountsSecondary, "find_primary", classmethod(lambda cls, _id: url))
    status, _, body = AccountsService.build_secondary().live_check(BEARER)
    assert (status, body.get("username")) == (200, "ann")
    assert at_door == [("/ragon/v1/users/me", "Bearer k")]
    assert path.read_bytes() == before, "the pin stays as it is"


def test_a_running_follower_finds_the_door_when_the_port_closes(at_door, machine, closed):
    """The address is looked up once, at the start of the service; the port may close later."""
    own = NodeIdentity.read()
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(machine / SERVER_CERT, machine / SERVER_KEY)
    handler = http.server.BaseHTTPRequestHandler
    server = http.server.HTTPServer((HOST, 0), handler)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    path = pin((machine / CA_CERT).read_bytes(), own)
    url = AccountsSecondary.gate_url(HOST, server.server_address[1])
    follower = AccountsSecondary(url, path, node_id=own)
    worker = threading.Thread(target=server.handle_request)
    worker.start()
    assert follower.ask("GET", "/ragon/v1/users/me", BEARER)[0] == 501, "the open port is asked"
    worker.join()
    assert at_door == []
    server.server_close()
    assert follower.ask("GET", "/ragon/v1/users/me", BEARER)[0] == 200


def signed(folder, node, *, role):
    """A certificate of the cluster's authority for `node`: a member's, or a primary's."""
    key = NodeCertificateReceiver.new_key()
    request = NodeCertificateReceiver.request_for(key)
    if role:
        leaf = ClusterAuthority.sign_primary(["ragon.local", ClusterTls.node_name(node)], request)
    else:
        leaf = ClusterAuthority.sign_node(node, request)
    (folder / "leaf.pem").write_text(leaf)
    (folder / "leaf.key").write_bytes(key)
    return folder / "leaf.pem", folder / "leaf.key"


@pytest.mark.usefixtures("primary")
@pytest.mark.parametrize("held", ["machine", "cluster"])
@pytest.mark.parametrize("who", ["member", "former-primary", "stranger"])
def test_another_machine_at_the_door_is_sent_nothing(
    machine,
    closed,
    pretender,
    tmp_path,
    held,
    who,
):
    """Each says the primary's id and shows the cluster's authority; none has its certificate."""
    own = NodeIdentity.read()
    ClusterAuthority.ensure()
    cluster = ClusterTls.authority_pem().encode()
    if who == "stranger":
        folder = ModelGateTls.ensure(tmp_path / "stranger", ["localhost", "ragon.local"])
        leaf, key = folder / SERVER_CERT, folder / SERVER_KEY
    else:
        leaf, key = signed(tmp_path, OTHER, role=who == "former-primary")
    seen = pretender(leaf, key, cluster, own)
    pem = (machine / CA_CERT).read_bytes() if held == "machine" else cluster
    path = pin(pem, own)
    follower = AccountsSecondary(AccountsSecondary.gate_url(HOST, closed), path, node_id=own)
    status, _, body = follower.live_check(BEARER)
    assert (status, body["error"]["message"]) == (401, UNREACHABLE)
    assert seen == [], "nothing was sent to it"
    with pytest.raises(OSError):
        AccountsSecondary.fetch_ca(HOST, closed, own)
    assert path.read_bytes() == pem


def test_a_wrong_certificate_at_the_model_port_is_no_reason_to_try_the_door(
    at_door, machine, tmp_path
):
    """Only a port that nobody answers at is closed; another machine there is refused as before."""
    own = NodeIdentity.read()
    other = ModelGateTls.ensure(tmp_path / "other", ["localhost"])
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(other / SERVER_CERT, other / SERVER_KEY)
    with socket.create_server((HOST, 0)) as listener:

        def shake():
            link, _ = listener.accept()
            with pytest.raises(OSError):
                context.wrap_socket(link, server_side=True).recv(1)

        worker = threading.Thread(target=shake)
        worker.start()
        url = AccountsSecondary.gate_url(HOST, listener.getsockname()[1])
        path = pin((machine / CA_CERT).read_bytes(), own)
        with pytest.raises(OSError, match=UNREACHABLE):
            AccountsSecondary(url, path, node_id=own).ask("GET", "/ragon/v1/users/me", BEARER)
        worker.join()
    assert at_door == []


@pytest.mark.parametrize("held", ["machine", "nothing"])
def test_node_primary_pins_a_primary_whose_model_port_is_closed(
    at_door, machine, closed, held, monkeypatch, capsys
):
    """`ragon-admin node primary <name>` on a follower, and the key it registers there."""
    own = NodeIdentity.read()
    known = (machine / CA_CERT).read_bytes()
    if held == "machine":
        pin(known, own)
    kept = []
    monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: OTHER))
    monkeypatch.setattr("dreamference.node.service_key.ServiceKey.read", lambda: None)
    monkeypatch.setattr("dreamference.node.service_key.ServiceKey.write", kept.append)
    monkeypatch.setattr(AccountsMigrate, "advertise", classmethod(lambda cls: None))
    monkeypatch.setattr(AccountsMigrate, "follow_role", classmethod(lambda cls: None))
    before = AccountsMigrate.describe(own)
    # The door serves out of this home, and a primary that follows another leaves its cluster and
    # drops its certificates (#3746): the follower in this test is not a primary.
    NodeSettings.write_value("auth", None)
    assert AccountsMigrate.pin_named("box", OTHER, lambda: [advert(own, closed)]) == 0
    expected = known if held == "machine" else ClusterTls.authority_pem().encode()
    assert AccountsSecondary.ca_path(own).read_bytes() == expected
    assert NodeSettings.pinned_primary() == own
    assert [path for path, _ in at_door] == ["/ragon/v1/nodes"] and kept == ["sk-node"]
    # The person compares this with what the primary prints: it has to be there.
    fingerprint = ModelGateTls.fingerprint(expected)
    assert fingerprint in capsys.readouterr().out and fingerprint in before


@pytest.fixture
def busy_gate():
    """A gate that runs behind the door and refuses everything for now."""
    servers = []

    class Busy(socketserver.StreamRequestHandler):
        def handle(self):
            while self.rfile.readline().strip():
                pass
            body = json.dumps({"error": {"code": "overloaded"}}).encode()
            head = f"HTTP/1.1 503 Service Unavailable\r\nContent-Length: {len(body)}\r\n\r\n"
            self.wfile.write(head.encode() + body)

    def start(path):
        servers.append(socketserver.ThreadingUnixStreamServer(str(path), Busy))
        threading.Thread(target=servers[-1].serve_forever, daemon=True).start()

    yield start
    for server in servers:
        server.shutdown()
        server.server_close()


@pytest.mark.parametrize("held", ["machine", "cluster", "nothing", "stranger"])
@pytest.mark.parametrize("gate", ["runs", "busy", "dead"])
def test_a_follower_takes_over_when_the_door_says_that_the_gate_is_dead(  # noqa: PLR0913 - fixtures
    at_door,
    door,  # noqa: F811
    machine,
    closed,
    tmp_path,
    busy_gate,
    held,
    gate,
):
    """The door's socket listens on without a gate (tracker #2404); only a proven primary is believed."""
    own = NodeIdentity.read()
    if held == "machine":
        pin((machine / CA_CERT).read_bytes(), own)
    elif held == "cluster":
        pin(ClusterTls.authority_pem().encode(), own)
    elif held == "stranger":
        pin((ModelGateTls.ensure(tmp_path / "other", ["localhost"]) / CA_CERT).read_bytes(), own)
    if gate != "runs":
        ModelGateDoor.socket_path(door.behind_folder, MODEL_PORT).unlink()
    if gate == "busy":
        busy_gate(ModelGateDoor.socket_path(door.behind_folder, MODEL_PORT))
    page = Emergency(
        advertisement=lambda: {"primary": own, "primary_url": f"https://{HOST}:{closed}"},
        has_backup=lambda: False,
        run=lambda *_args, **_options: SimpleNamespace(returncode=0),
        system=lambda: "Linux",
        model_port=lambda: closed,
    )
    gone = gate == "dead" and held in ("machine", "cluster")
    assert page.status()["primary"]["reachable"] is not gone
    refused = page.promote("code", "passphrase")
    assert refused == {"ok": False, "error": MESSAGES["no_backup" if gone else "primary_up"]}
    assert at_door == [], "no key is sent"


@pytest.mark.usefixtures("primary", "machine")
def test_first_contact_at_the_door_refuses_another_primary(
    closed,
    pretender,
    tmp_path,
):
    """Its certificate names another node than the one that was asked for: nothing is pinned."""
    own = NodeIdentity.read()
    ClusterAuthority.ensure()
    leaf, key = signed(tmp_path, OTHER, role=True)
    cluster = ClusterTls.authority_pem().encode()
    seen = pretender(leaf, key, cluster, own)
    assert AccountsMigrate.pin_named("box", OTHER, lambda: [advert(own, closed)]) == 1
    assert not AccountsSecondary.ca_path(own).exists() and NodeSettings.pinned_primary() is None
    assert [path for path, _ in seen] == ["/ragon/v1/ca.pem"], "its public authority alone"


@pytest.mark.parametrize("open_port", [443, 8000, None])
def test_a_follower_takes_over_only_from_a_primary_that_is_gone(open_port, monkeypatch):
    """One that closed its model port still answers at its door."""
    monkeypatch.setattr(primary_door, "DOOR_PORT", 443)
    page = Emergency(
        reachable=lambda _host, port: port == open_port,
        has_backup=lambda: False,
        run=lambda *_args, **_options: SimpleNamespace(returncode=0),
    )
    monkeypatch.setattr(page, "_primary", lambda: (OTHER, ("192.0.2.7", 8000)))
    monkeypatch.setattr(page, "_refusal", lambda: None)
    up = open_port is not None
    assert page.status()["primary"]["reachable"] is up
    refused = page.promote("code", "passphrase")
    assert refused == {"ok": False, "error": MESSAGES["primary_up" if up else "no_backup"]}


@pytest.fixture
def model_port(machine):
    """Opens the primary's model port again, or another machine's; it answers `me` as `bea`."""
    servers = []

    class Side(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_args):
            return

        def do_GET(self):
            self.server.seen.append(self.headers["Authorization"])
            data = b'{"username": "bea"}'
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    def start(folder=machine, pair=None):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(*(pair or (folder / SERVER_CERT, folder / SERVER_KEY)))
        server = http.server.ThreadingHTTPServer((HOST, 0), Side)
        server.seen = []
        server.handle_error = lambda *_args: None
        server.socket = context.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        servers.append(server)
        return server

    yield start
    for server in servers:
        server.shutdown()
        server.server_close()


def said_by(follower):
    return follower.live_check(BEARER)[2].get("username")


@pytest.mark.parametrize("door_is", ["left", "gone"])
def test_a_primary_pinned_at_its_door_is_known_at_its_reopened_model_port(
    at_door, machine, closed, model_port, monkeypatch, door_is
):
    """`node door --remove` opens the model port and takes the door away (tracker #2330)."""
    own = NodeIdentity.read()
    cluster = ClusterTls.authority_pem().encode()
    path = pin(cluster, own)
    assert (
        said_by(AccountsSecondary(AccountsSecondary.gate_url(HOST, closed), path, node_id=own))
        == "ann"
    )
    at_door.clear()
    if door_is == "gone":
        monkeypatch.setattr(primary_door, "DOOR_PORT", closed)
    port = model_port()
    url = AccountsSecondary.gate_url(HOST, port.server_address[1])
    assert said_by(AccountsSecondary(url, path, node_id=own)) == "bea"
    assert port.seen == ["Bearer k"] and at_door == []
    assert path.read_bytes() == cluster, "the pin stays the cluster's"
    assert AccountsSecondary.machine_ca_path(own).read_bytes() == (machine / CA_CERT).read_bytes()


def test_a_primary_pinned_at_its_door_and_never_asked_there_is_found_there_first(
    at_door, model_port
):
    """The model port's certificate says nothing to this node; the door proves the primary."""
    own = NodeIdentity.read()
    path = pin(ClusterTls.authority_pem().encode(), own)
    port = model_port()
    url = AccountsSecondary.gate_url(HOST, port.server_address[1])
    assert [said_by(AccountsSecondary(url, path, node_id=own)) for _ in range(2)] == ["ann", "bea"]
    assert at_door == [("/ragon/v1/users/me", "Bearer k")] and port.seen == ["Bearer k"]


@pytest.mark.usefixtures("primary")
@pytest.mark.parametrize("who", ["member", "former-primary", "stranger"])
def test_a_stranger_at_the_model_port_and_at_the_door_is_sent_nothing(
    machine, model_port, pretender, tmp_path, who
):
    """The pin is the cluster's; neither port proves to be the primary, so nothing is sent or kept."""
    own = NodeIdentity.read()
    ClusterAuthority.ensure()
    cluster = ClusterTls.authority_pem().encode()
    stranger = ModelGateTls.ensure(tmp_path / "stranger", ["localhost", "ragon.local"])
    if who == "stranger":
        leaf, key = stranger / SERVER_CERT, stranger / SERVER_KEY
    else:
        leaf, key = signed(tmp_path, OTHER, role=who == "former-primary")
    seen = pretender(leaf, key, cluster, own)
    port = model_port(stranger)
    path = pin(cluster, own)
    url = AccountsSecondary.gate_url(HOST, port.server_address[1])
    status, _, body = AccountsSecondary(url, path, node_id=own).live_check(BEARER)
    assert (status, body["error"]["message"]) == (401, UNREACHABLE)
    assert seen == [] and port.seen == []
    assert not AccountsSecondary.machine_ca_path(own).exists()


@pytest.mark.parametrize("forgery", ["machine-ca.pem", "ca.pem"])
def test_the_authority_of_a_machine_that_cannot_prove_it_is_not_kept(
    at_door, closed, tmp_path, monkeypatch, forgery
):
    """The door gives another machine's, which has no key under it, or the machine names another cluster."""
    own = NodeIdentity.read()
    other = ModelGateTls.ensure(tmp_path / "other", ["localhost"])
    get = primary_door.PrimaryDoor._get

    def forged(self, link, path):
        raw = get(self, link, path)
        return (other / CA_CERT).read_bytes() if path.endswith("/" + forgery) else raw

    monkeypatch.setattr(primary_door.PrimaryDoor, "_get", forged)
    path = pin(ClusterTls.authority_pem().encode(), own)
    url = AccountsSecondary.gate_url(HOST, closed)
    assert said_by(AccountsSecondary(url, path, node_id=own)) == "ann"
    assert not AccountsSecondary.machine_ca_path(own).exists()


@pytest.mark.parametrize("way", ["chosen", "pushed", "moved"])
def test_a_new_pin_does_not_take_over_what_the_old_one_proved(at_door, closed, monkeypatch, way):
    own = NodeIdentity.read()
    kept = AccountsSecondary.machine_ca_path(own)
    kept.parent.mkdir(parents=True)
    kept.write_text("of a pin that was deleted")
    stale = AccountsSecondary.name_path(own)
    stale.write_text("https://old.example:8000")
    monkeypatch.setattr(AccountsMigrate, "register_node_key", classmethod(lambda cls, *_args: None))
    monkeypatch.setattr(AccountsMigrate, "advertise", classmethod(lambda cls: None))
    monkeypatch.setattr(AccountsMigrate, "follow_role", classmethod(lambda cls: None))
    if way == "chosen":
        AccountsMigrate.pin(advert(own, closed))
    elif way == "moved":
        assert MovePrimary.pin_ca(own, ClusterTls.authority_pem()) == ""
    else:
        sent = json.loads(NodeAdminRuntime.prepare_push(own, "ssh-ed25519 AAAA primary")(OTHER))
        del sent[KEY_TAG]
        monkeypatch.setattr(NodeIdentity, "read", classmethod(lambda cls: OTHER))
        for name, value in (("auth_primary", None), ("primary_unchosen", True)):
            monkeypatch.setattr(NodeSettings, name, classmethod(lambda cls, value=value: value))
        assert NodeAdminRuntime.push_follow(io.StringIO(json.dumps(sent)))
    assert AccountsSecondary.ca_path(own).is_file() and not kept.exists()
    assert not stale.exists(), "the DNS name of an earlier pairing (#5516)"


@pytest.fixture
def silent_port():
    """A TLS server with the given certificate; it answers nothing and keeps every byte it is sent."""
    stopped = []

    def start(pair):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(*pair)
        listener = socket.create_server((HOST, 0))
        links, seen = [], []

        def serve():
            while True:
                try:
                    link, _ = listener.accept()
                except OSError:
                    return
                links.append(link)
                link.settimeout(5)
                try:
                    with context.wrap_socket(link, server_side=True) as secured:
                        seen.append(secured.recv(65536))
                except OSError:
                    seen.append(b"")

        worker = threading.Thread(target=serve, daemon=True)
        worker.start()

        def stop():
            with contextlib.suppress(OSError):
                listener.shutdown(socket.SHUT_RDWR)
            listener.close()
            worker.join(10)
            return seen

        stopped.append(stop)
        return listener.getsockname()[1], stop

    yield start
    for stop in stopped:
        stop()


@pytest.fixture(params=["alone", "with-the-machines"])
def cluster_pin(request, at_door, machine):
    """The cluster's authority as this node's pin, also with the machine's own kept beside it."""
    own = NodeIdentity.read()
    path = pin(ClusterTls.authority_pem().encode(), own)
    if request.param != "alone":
        AccountsSecondary.machine_ca_path(own).write_bytes((machine / CA_CERT).read_bytes())
    return path


@pytest.fixture(params=["open", "closed"])
def door_is(request, at_door, closed, monkeypatch):
    if request.param == "closed":
        monkeypatch.setattr(primary_door, "DOOR_PORT", closed)
    return request.param


@pytest.mark.parametrize("who", ["member", "former-primary"])
def test_another_machine_of_the_cluster_at_the_model_port_is_sent_nothing(
    at_door, cluster_pin, door_is, silent_port, tmp_path, who
):
    """The pinned authority signed its certificate, but for another node (tracker #2466)."""
    own = NodeIdentity.read()
    port, stop = silent_port(signed(tmp_path, OTHER, role=who == "former-primary"))
    follower = AccountsSecondary(AccountsSecondary.gate_url(HOST, port), cluster_pin, node_id=own)
    status, _, body = follower.live_check(BEARER)
    assert stop() == [b""], "one connection, and no byte of the request on it"
    if door_is == "open":
        assert (status, body.get("username")) == (200, "ann")
        assert at_door == [("/ragon/v1/users/me", "Bearer k")]
    else:
        assert (status, body["error"]["message"]) == (401, UNREACHABLE)
        assert at_door == []


@pytest.mark.parametrize("shown", ["cluster", "machine"])
@pytest.mark.parametrize("held", ["cluster", "cluster-and-machine", "machine"])
def test_the_pinned_primary_at_its_model_port_is_asked_there(
    at_door, machine, model_port, tmp_path, held, shown
):
    """By its own certificate of the cluster's authority, or by its machine's own (tracker #2466)."""
    own = NodeIdentity.read()
    known = (machine / CA_CERT).read_bytes()
    path = pin(known if held == "machine" else ClusterTls.authority_pem().encode(), own)
    if held == "cluster-and-machine":
        AccountsSecondary.machine_ca_path(own).write_bytes(known)
    pair = signed(tmp_path, own, role=True) if shown == "cluster" else None
    port = model_port(pair=pair)
    url = AccountsSecondary.gate_url(HOST, port.server_address[1])
    said = said_by(AccountsSecondary(url, path, node_id=own))
    if shown in held:
        assert said == "bea" and port.seen == ["Bearer k"] and at_door == []
    else:
        assert port.seen == [], "a certificate of an authority that is not known here"
