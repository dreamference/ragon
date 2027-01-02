"""The gate's TLS: the node's CA, HTTPS and plain HTTP on one port (specs/DREAMFERENCE_AUTH.md §6).

The CA and server certificate are made in the test's home, the gate runs on a scratch loopback
port in front of a stand-in model server, and every `docker` call is faked. A peer that is not
loopback is simulated by making the gate's loopback test answer no.
"""

import asyncio
import contextlib
import hashlib
import http.client
import json
import os
import shutil
import socket
import ssl
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import pytest
from cryptography import x509

from dreamference.vllm_server import model_gate
from dreamference.vllm_server.model_gate import ModelGate
from dreamference.vllm_server.model_gate_auth import ModelGateAuth
from dreamference.vllm_server.model_gate_service import ModelGateService
from dreamference.vllm_server.model_gate_tls import ModelGateTls
from tests.test_node_report import end_process

NAMES = ["localhost"]


class Echo(BaseHTTPRequestHandler):
    """A stand-in model server: answers every GET with the credential it saw."""

    def log_message(self, message_format, *args):
        return

    def do_GET(self):
        body = json.dumps({"path": self.path, "authorization": self.headers.get("Authorization")})
        data = body.encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(data)


@pytest.fixture
def certificates(tmp_path):
    """The node's CA and server certificate, made and staged as `server start` does."""
    folder = ModelGateTls.ensure(tmp_path / "tls", NAMES)
    gate_dir = tmp_path / "gate"
    gate_dir.mkdir()
    assert ModelGateTls.stage(folder, gate_dir)
    return {"folder": folder, "gate": gate_dir}


def run_gate(state_dir, tls_dir):
    """Start the gate in front of an echo server; returns what `stop` needs and the port."""
    upstream = ThreadingHTTPServer(("127.0.0.1", 0), Echo)
    threading.Thread(target=upstream.serve_forever, daemon=True).start()
    loop = asyncio.new_event_loop()
    service = ModelGateService(
        ("127.0.0.1", 0),
        ("127.0.0.1", upstream.server_address[1]),
        str(state_dir),
        tls_dir=str(tls_dir) if tls_dir else None,
    )
    port = loop.run_until_complete(service.start())
    thread = threading.Thread(target=loop.run_forever, daemon=True)
    thread.start()
    return {"loop": loop, "thread": thread, "service": service, "upstream": upstream, "port": port}


def stop_gate(gate):
    loop, service = gate["loop"], gate["service"]
    loop.call_soon_threadsafe(service.server.close)
    loop.call_soon_threadsafe(loop.stop)
    gate["thread"].join(10)

    async def finish():
        pending = asyncio.all_tasks() - {asyncio.current_task()}
        for task in pending:
            task.cancel()
        await asyncio.gather(*pending, return_exceptions=True)

    loop.run_until_complete(finish())
    loop.close()
    gate["upstream"].shutdown()
    gate["upstream"].server_close()


@pytest.fixture
def tls_gate(certificates):
    (certificates["gate"] / "node.json").write_text(
        json.dumps({"node_id": "id-1", "name": "box", "primary_id": None}), encoding="utf-8"
    )
    gate = run_gate(certificates["gate"], certificates["gate"] / "tls")
    gate.update(certificates)
    yield gate
    stop_gate(gate)


@pytest.fixture
def plain_gate(tmp_path):
    state = tmp_path / "plain"
    state.mkdir()
    gate = run_gate(state, None)
    yield gate
    stop_gate(gate)


@pytest.fixture
def remote(monkeypatch):
    """Every peer looks like another machine on the LAN."""
    monkeypatch.setattr(ModelGateService, "is_loopback", classmethod(lambda cls, peer: False))


@pytest.fixture
def signed_in(monkeypatch):
    """The accounts service accepts every credential (AUTH §10: a bad one gets 401 at once)."""

    async def accept(self, bearer):
        return {"name": "someone", "sub": "u1", "claims": None}

    monkeypatch.setattr(ModelGateAuth, "lookup", accept)


def client_context(gate):
    return ssl.create_default_context(cafile=str(gate["folder"] / "ca.pem"))


def ask(port, path, headers=None, context=None, method="GET"):
    """One request; returns status, body and headers."""
    if context is None:
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    else:
        connection = http.client.HTTPSConnection("127.0.0.1", port, timeout=10, context=context)
    try:
        connection.request(method, path, headers=headers or {})
        response = connection.getresponse()
        return response.status, response.read(), dict(response.getheaders())
    finally:
        connection.close()


def _published_generation(folder):
    current = folder / "current"
    if os.name == "nt":
        assert current.is_file() and not current.is_symlink()
        return folder / "generations" / current.read_text(encoding="ascii").strip()
    return current.resolve(strict=True)


def test_the_ca_is_made_once_with_private_keys(tmp_path):
    folder = ModelGateTls.ensure(tmp_path / "tls", NAMES)
    current = _published_generation(folder)
    names = ("ca.key", "ca.pem", "server.key", "server.pem")
    if os.name == "nt":
        for name in names:
            alias = folder / name
            assert alias.is_file() and not alias.is_symlink()
            assert alias.read_bytes() == (current / name).read_bytes()
        from dreamference.node.service_key import is_private_path

        for secret in ("ca.key", "server.key"):
            assert is_private_path(folder / secret)
        assert is_private_path(folder)
    else:
        assert all((folder / name).resolve() == current / name for name in names)
        for secret in ("ca.key", "server.key"):
            assert (folder / secret).stat().st_mode & 0o777 == 0o600
        assert folder.stat().st_mode & 0o777 == 0o700
    ca_key, ca_pem = (folder / "ca.key").read_bytes(), (folder / "ca.pem").read_bytes()
    server = (folder / "server.pem").read_bytes()
    ModelGateTls.ensure(folder, NAMES)
    assert (folder / "server.pem").read_bytes() == server  # still fits: kept
    ModelGateTls.ensure(folder, [*NAMES, "box.local"])
    assert (folder / "ca.key").read_bytes() == ca_key  # never rotated
    assert (folder / "ca.pem").read_bytes() == ca_pem
    renewed = x509.load_pem_x509_certificate((folder / "server.pem").read_bytes())
    names = renewed.extensions.get_extension_for_class(x509.SubjectAlternativeName).value
    assert {"localhost", "box.local"} <= set(names.get_values_for_type(x509.DNSName))
    assert renewed.issuer == x509.load_pem_x509_certificate(ca_pem).subject


def test_staging_never_copies_the_cas_key(certificates):
    staged = certificates["gate"] / "tls"
    assert all((staged / name).is_file() for name in ("ca.pem", "server.key", "server.pem"))
    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(staged / "server.key")
    else:
        assert (staged / "server.key").stat().st_mode & 0o777 == 0o600
    assert not list(staged.rglob("ca.key"))
    (_published_generation(certificates["folder"]) / "server.key").unlink()
    assert ModelGateTls.stage(certificates["folder"], certificates["gate"])
    assert ModelGateTls.server_context(staged) is not None


def test_paired_info_attests_only_the_staged_public_leaf(certificates, monkeypatch):
    from dreamference.node.node_serve import NodeServe

    monkeypatch.setattr(model_gate, "GATE_DIR", certificates["gate"])
    leaf = certificates["gate"] / "tls" / "server.pem"
    from dreamference.night_shift import NightShiftHost

    monkeypatch.setattr(NodeServe, "linger", lambda: True)
    monkeypatch.setattr(NightShiftHost, "mem_available_bytes", lambda: None)
    monkeypatch.setattr(NightShiftHost, "mem_total_bytes", lambda: None)
    assert NodeServe.info()["model_probe_leaf"] == leaf.read_text(encoding="utf-8")
    private_key = (certificates["folder"] / "server.key").read_bytes()
    if os.name == "nt":
        public_pem = leaf.read_text(encoding="utf-8")
        leaf.write_bytes(private_key)
        assert NodeServe.model_probe_certificate() == public_pem
        leaf = _published_generation(leaf.parent) / leaf.name
    leaf.write_bytes(private_key)
    assert NodeServe.model_probe_certificate() is None
    leaf.unlink()
    assert NodeServe.model_probe_certificate() is None
    assert not leaf.exists()


def _probe_enrolled_tls_gate(node_id: str, expected_port: int, candidate: str) -> bytes:
    from dreamference.node.node_pairing import NodePairing

    resolved_port = int(candidate.rsplit(":", 1)[1])
    proof = json.loads(
        (NodePairing.nodes_dir() / "model-probe" / f"{node_id}.json").read_text(encoding="utf-8")
    )
    assert proof["port"] == resolved_port == expected_port
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.verify_flags |= getattr(ssl, "VERIFY_X509_PARTIAL_CHAIN", 0)
    context.load_verify_locations(cadata=proof["leaf"])
    with (
        socket.create_connection(("127.0.0.1", resolved_port), timeout=5) as raw_sock,
        context.wrap_socket(raw_sock, server_hostname="localhost") as tls_sock,
    ):
        assert tls_sock.getpeercert(binary_form=True) == ssl.PEM_cert_to_DER_cert(proof["leaf"])
        tls_sock.sendall(
            f"GET /v1/models HTTP/1.0\r\nHost: 127.0.0.1:{resolved_port}\r\nConnection: close\r\n\r\n".encode()
        )
        chunks = []
        while chunk := tls_sock.recv(4096):
            chunks.append(chunk)
    return b"".join(chunks)


@pytest.mark.skipif(
    not sys.platform.startswith("linux"),
    reason="PairedModelTrust.current() pins host keys on Linux only",
)
def test_enrolled_non_default_gate_resolves_and_authenticates_each_topology(tls_gate, monkeypatch):
    from dreamference.config.ports import DEFAULT_MODEL_PORT
    from dreamference.night_shift import NightShiftHost
    from dreamference.node.node_advertiser import NodeAdvertiser
    from dreamference.node.node_browser import NodeBrowser
    from dreamference.node.node_pairing import NodePairing
    from dreamference.node.node_serve import NodeServe

    assert tls_gate["port"] != DEFAULT_MODEL_PORT
    monkeypatch.setattr(model_gate, "GATE_DIR", tls_gate["gate"])
    monkeypatch.setattr(NodeAdvertiser, "model_port", classmethod(lambda cls: tls_gate["port"]))
    monkeypatch.setattr(NodeServe, "linger", lambda: True)
    monkeypatch.setattr(NightShiftHost, "mem_available_bytes", lambda: None)
    monkeypatch.setattr(NightShiftHost, "mem_total_bytes", lambda: None)

    lan_ip = socket.inet_ntoa(bytes((192, 168, 1, 41)))
    multicast_ip = socket.inet_ntoa(bytes((192, 168, 1, 42)))
    overlay_ip = socket.inet_ntoa(bytes((100, 72, 0, 41)))
    overlay_name = f"gate-peer.{NodePairing.overlay_domain()}"
    key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"

    identity = NodePairing.key_path()
    identity.parent.mkdir(parents=True, exist_ok=True)
    identity.write_text("test identity", encoding="utf-8")
    NodePairing.nodes_dir().mkdir(parents=True, exist_ok=True)

    records = [
        {
            "node": "id-1",
            "name": "fixed-gate",
            "user": "peer",
            "ssh_port": 22,
            "address_fixed": True,
            "address": lan_ip,
        },
        {
            "node": "id-overlay",
            "name": "overlay-gate",
            "user": "peer",
            "ssh_port": 22,
            "overlay_name": overlay_name,
        },
        {"node": "id-lan", "name": "lan-gate", "user": "peer", "ssh_port": 22},
    ]
    NodePairing.known_hosts().write_text(
        "".join(f"{NodePairing.host_alias(rec['node'])} {key}\n" for rec in records),
        encoding="utf-8",
    )
    for rec in records:
        NodePairing._save(rec)

    real_run = subprocess.run
    monkeypatch.setattr(NodePairing, "resolve", lambda rec: f"{rec['node']}.invalid")

    def enroll_from_node_serve(argv, **kwargs):
        if argv[0] == "ssh-keygen":
            return real_run(argv, **kwargs)
        if argv[1] == "-G":
            return subprocess.CompletedProcess(argv, 0, "hostname gate.invalid", "")
        node_id = next(
            a.split("HostKeyAlias=ragon-node-", 1)[1]
            for a in argv
            if a.startswith("HostKeyAlias=ragon-node-")
        )
        return subprocess.CompletedProcess(
            argv, 0, json.dumps(dict(NodeServe.info(), node=node_id)), ""
        )

    monkeypatch.setattr(subprocess, "run", enroll_from_node_serve)
    for rec in records:
        assert NodePairing.run(rec, "info").returncode == 0
    monkeypatch.setattr(subprocess, "run", real_run)

    monkeypatch.setattr(NodePairing, "_monitor_overlay_peers", lambda _: {overlay_name: overlay_ip})
    monkeypatch.setattr(
        NodeBrowser,
        "browse",
        lambda *, merge, local_only: [
            {"node": "id-lan", "address": multicast_ip, "port": str(tls_gate["port"])}
        ],
    )
    port = tls_gate["port"]
    resolved = NodePairing.model_probe_addresses(["id-1", "id-overlay", "id-lan"])
    assert resolved == {
        "id-1": [f"{lan_ip}:{port}"],
        "id-overlay": [f"{overlay_ip}:{port}"],
        "id-lan": [f"{multicast_ip}:{port}"],
    }
    for node_id, candidates in resolved.items():
        wire = _probe_enrolled_tls_gate(node_id, port, candidates[0])
        assert b"200 OK" in wire and b"X-Ragon-Node-Id: id-1" in wire


def test_the_fingerprint_is_the_sha256_of_the_certificate(certificates):
    pem = (certificates["folder"] / "ca.pem").read_bytes()
    der = ssl.PEM_cert_to_DER_cert(pem.decode())
    expected = hashlib.sha256(der).hexdigest().upper()
    fingerprint = ModelGateTls.fingerprint(pem)
    assert fingerprint.replace(":", "") == expected
    assert len(fingerprint.split(":")) == 32


def test_https_serves_the_node_info_and_the_ca_without_credentials(tls_gate):
    context = client_context(tls_gate)
    status, body, _ = ask(tls_gate["port"], "/ragon/v1/info", context=context)
    assert status == 200
    info = json.loads(body)
    ca_pem = (tls_gate["folder"] / "ca.pem").read_bytes()
    assert info["node_id"] == "id-1"
    assert info["name"] == "box"
    assert info["primary_id"] is None
    assert info["tls"] is True
    assert info["ca_fingerprint_sha256"] == ModelGateTls.fingerprint(ca_pem)
    status, body, headers = ask(tls_gate["port"], "/ragon/v1/ca.pem", context=context)
    assert (status, body) == (200, ca_pem)
    assert headers["Content-Type"] == "application/x-pem-file"
    state = tls_gate["gate"] / "node.json"
    node = json.loads(state.read_text(encoding="utf-8"))
    state.write_text(json.dumps({**node, "version": "0.9.12"}), encoding="utf-8")
    status, body, _ = ask(tls_gate["port"], "/ragon/v1/version", context=context)
    assert (status, json.loads(body)) == (200, {"version": "0.9.12"})


def test_the_ca_answer_names_the_authority_this_node_answers_for(tls_gate, tmp_path):
    """A client binds itself to the named authority: the cluster's one, on a node of a cluster."""

    def named(method="GET"):
        status, body, headers = ask(
            tls_gate["port"], "/ragon/v1/ca.pem", context=client_context(tls_gate), method=method
        )
        assert (status, body) == (200, own if method == "GET" else b"")
        return headers.get("X-Ragon-Authority")

    def digest(pem):
        return hashlib.sha256(ssl.PEM_cert_to_DER_cert(pem.decode())).hexdigest()

    own = (tls_gate["folder"] / "ca.pem").read_bytes()
    assert named() == named("HEAD") == digest(own)
    cluster = tmp_path / "cluster-tls"
    cluster.mkdir()
    tls_gate["service"].cluster_dir = cluster
    assert named() == digest(own), "a folder without an authority is no cluster yet"
    first = (ModelGateTls.ensure(tmp_path / "first", NAMES) / "ca.pem").read_bytes()
    trust = cluster / "trust.pem"
    trust.write_bytes(first + own)
    assert named() == named("HEAD") == digest(first)
    for damaged in (first[: len(first) // 2], b"", b"-----BEGIN CERTIFICATE-----\n*\n"):
        trust.write_bytes(damaged)
        assert named() is None, "never this machine's in the cluster's place"
    trust.unlink()
    trust.mkdir()
    assert named() is None


def test_a_node_of_a_cluster_names_the_primary_it_follows(tls_gate):
    path = tls_gate["gate"] / "node.json"
    before = json.loads(path.read_text(encoding="utf-8"))
    context = client_context(tls_gate)
    for follows in (None, "11111111-aaaa"):
        path.write_text(json.dumps({**before, "follows": follows}), encoding="utf-8")
        info = json.loads(ask(tls_gate["port"], "/ragon/v1/info", context=context)[1])
        assert info.get("follows") == follows
        assert info["primary_id"] is None


def test_https_carries_credentials_through(tls_gate, remote, signed_in):
    status, body, _ = ask(
        tls_gate["port"],
        "/v1/embeddings",
        {"Authorization": "Bearer token-1"},
        context=client_context(tls_gate),
    )
    assert status == 200
    assert json.loads(body)["authorization"] == "Bearer token-1"


def test_plain_http_without_credentials_is_served_and_counted(tls_gate, remote):
    status, body, _ = ask(tls_gate["port"], "/v1/models")
    assert status == 200
    assert json.loads(body)["path"] == "/v1/models"
    counts = tls_gate["service"].plain_counts
    assert list(counts.values()) == [1]
    status, body, _ = ask(tls_gate["port"], "/ragon-gate")
    assert json.loads(body)["plain_http"] == counts


@pytest.mark.parametrize(
    ("path", "headers"),
    [
        ("/v1/models", {"Authorization": "Bearer token-1"}),
        ("/v1/models", {"api-key": "token-1"}),
        ("/oauth/token", {}),
        ("/ragon/v1/info", {}),
        ("/ragon/v1/ca.pem", {}),
    ],
)
def test_plain_http_with_a_credential_or_a_node_route_is_told_to_use_https(
    tls_gate, remote, path, headers
):
    status, body, _ = ask(tls_gate["port"], path, headers)
    assert status == 403
    assert json.loads(body)["error"]["message"] == "Use https://"
    assert tls_gate["service"].plain_counts == {}


DEVICE_REQUESTS = [
    ("POST", "/api/accounts/deviceauth/usercode"),
    ("POST", "/api/accounts/deviceauth/token"),
    ("GET", "/codex/device"),
    ("GET", "/codex/device?x=1"),
]


@pytest.mark.parametrize(("method", "path"), DEVICE_REQUESTS)
def test_plain_http_from_another_machine_starts_no_device_sign_in(tls_gate, remote, method, path):
    status, body, headers = ask(tls_gate["port"], path, method=method)
    assert (status, json.loads(body)["error"]["code"]) == (403, "https_required")
    assert "Location" not in headers
    assert tls_gate["service"].plain_counts == {}


@pytest.mark.parametrize(("method", "path"), DEVICE_REQUESTS)
def test_plain_http_from_loopback_reaches_the_device_sign_in(tls_gate, method, path):
    with socket.socket() as spare:
        spare.bind(("127.0.0.1", 0))
        tls_gate["service"].accounts = spare.getsockname()
        # Nothing listens there: 503 is the gate's word for an accounts service it could not reach.
        assert ask(tls_gate["port"], path, method=method)[0] == 503


def test_plain_http_from_loopback_keeps_its_credentials(tls_gate, signed_in):
    status, body, _ = ask(tls_gate["port"], "/v1/embeddings", {"Authorization": "Bearer token-1"})
    assert status == 200
    assert json.loads(body)["authorization"] == "Bearer token-1"
    assert tls_gate["service"].plain_counts == {}


def test_a_failed_handshake_does_not_stop_the_port(tls_gate):
    with socket.create_connection(("127.0.0.1", tls_gate["port"]), timeout=10) as broken:
        broken.sendall(b"\x16\x03\x01\x00\x05hello")  # one record, not a ClientHello
        with contextlib.suppress(OSError):
            broken.recv(100)
    with socket.create_connection(("127.0.0.1", tls_gate["port"]), timeout=10):
        pass  # a client that closes before its first byte
    status, _, _ = ask(tls_gate["port"], "/ragon/v1/info", context=client_context(tls_gate))
    assert status == 200


def test_without_certificates_the_gate_serves_plain_http_as_before(plain_gate, remote, signed_in):
    status, body, _ = ask(plain_gate["port"], "/v1/embeddings", {"Authorization": "Bearer token-1"})
    assert status == 200
    assert json.loads(body)["authorization"] == "Bearer token-1"
    status, body, _ = ask(plain_gate["port"], "/ragon/v1/info")
    assert status == 200
    assert json.loads(body)["tls"] is False
    status, body, _ = ask(plain_gate["port"], "/ragon/v1/ca.pem")
    assert status == 404
    assert json.loads(body)["error"]["code"] == "no_tls"
    assert plain_gate["service"].plain_counts == {}


def fake_docker(monkeypatch):
    monkeypatch.setattr(
        subprocess,
        "run",
        lambda command, **kwargs: subprocess.CompletedProcess(command, 0, "", ""),
    )
    monkeypatch.setattr(
        ModelGate,
        "probe",
        classmethod(lambda cls, host, timeout=2.0: {"gate": "ragon", "state": "open"}),
    )


def test_starting_the_gate_stages_the_certificate_and_the_node_info(monkeypatch):
    monkeypatch.delenv("DREAMFERENCE_ACCOUNTS_ENABLED", raising=False)
    fake_docker(monkeypatch)
    assert ModelGate.start(8000, "image")
    for source in ("model_gate_tls.py", "model_gate_listener.py", "model_gate_door.py"):
        assert (model_gate.GATE_DIR / source).read_text(encoding="utf-8") == (
            model_gate.SERVICE_SOURCE.with_name(source).read_text(encoding="utf-8")
        )
    staged = model_gate.GATE_DIR / "tls"
    assert all((staged / name).is_file() for name in ("ca.pem", "server.key", "server.pem"))
    assert not list(model_gate.GATE_DIR.rglob("ca.key"))
    assert (staged / "ca.pem").read_bytes() == (ModelGateTls.directory() / "ca.pem").read_bytes()
    node = json.loads((model_gate.GATE_DIR / "node.json").read_text(encoding="utf-8"))
    from dreamference import __version__

    assert node["version"] == __version__
    assert set(node) == {
        "node_id",
        "name",
        "version",
        "primary_id",
        "primary_name",
        "issuer",
        "cluster",
        "accounts",
        "follows",
        "secondary",
    }
    assert node["primary_id"] is None  # no account store on this machine
    assert node["secondary"] is False  # nothing pinned: the gate keeps its own cache
    assert node["accounts"] is True  # accounts are on by default from 0.9.9


def test_a_node_that_cannot_make_its_certificate_serves_plain_http(monkeypatch, capsys):
    fake_docker(monkeypatch)
    stale = model_gate.GATE_DIR / "tls"
    stale.mkdir(parents=True)
    (stale / "server.pem").write_text("old", encoding="utf-8")

    def broken(cls, directory=None, names=None):
        raise ImportError("no cryptography")

    monkeypatch.setattr(ModelGateTls, "ensure", classmethod(broken))
    assert ModelGate.start(8000, "image")
    assert ModelGateTls.server_context(stale) is None
    assert "serves plain HTTP" in capsys.readouterr().out


def web_record(monkeypatch, tmp_path, pid, https_urls):
    """A `ragon web` server.json under a scratch CODEX_HOME, and a recording systemctl stand-in."""
    monkeypatch.setenv("CODEX_HOME", str(tmp_path))
    record = model_gate.ModelGate.web_server_file()
    record.parent.mkdir(parents=True)
    record.write_text(
        json.dumps({"pid": pid, "port": 3100, "https_urls": https_urls}), encoding="utf-8"
    )
    calls = []

    def systemctl(cls, *args):
        calls.append(args)
        return 0

    monkeypatch.setattr(ModelGate, "systemctl", classmethod(systemctl))
    return calls


@pytest.mark.skipif(
    os.name != "posix",
    reason="restart_plain_web restarts a systemd user unit and probes a pid with a signal: POSIX only by design",
)
def test_a_web_server_started_before_the_certificate_is_restarted_once_on_https(
    monkeypatch, tmp_path, capsys
):
    """The upgrade order of the 0.9.9 rehearsal: web up on plain HTTP, then `server start`."""
    fake_docker(monkeypatch)
    calls = web_record(monkeypatch, tmp_path, os.getpid(), [])
    assert ModelGate.start(8000, "image")
    assert calls == [
        ("is-active", "--quiet", "ragon-web.service"),
        ("try-restart", "ragon-web.service"),
    ]
    assert "restarted to serve HTTPS" in capsys.readouterr().out


@pytest.mark.parametrize("case", ["https", "dead", "inactive", "missing"])
def test_web_is_left_alone_when_it_serves_https_or_does_not_run_under_its_unit(
    monkeypatch, tmp_path, case
):
    fake_docker(monkeypatch)
    pid = os.getpid()
    if case == "dead":
        child = subprocess.Popen([sys.executable, "-c", "pass"])
        child.wait()
        pid = child.pid
    calls = web_record(
        monkeypatch, tmp_path, pid, ["https://localhost:3100/"] if case == "https" else []
    )
    if case == "inactive":
        monkeypatch.setattr(
            ModelGate, "systemctl", classmethod(lambda cls, *args: calls.append(args) or 3)
        )
    if case == "missing":
        ModelGate.web_server_file().unlink()
    assert ModelGate.start(8000, "image")
    assert ("try-restart", "ragon-web.service") not in calls


def test_the_copied_service_serves_https_on_its_own_as_the_container_runs_it(claim, tmp_path):
    """The files ModelGate.start copies, run without the package, find the staged certificate."""
    copy = tmp_path / "copy"
    copy.mkdir()
    source = model_gate.SERVICE_SOURCE
    for name in (
        "model_gate_service.py",
        "model_gate_adapters.py",
        "model_gate_metrics.py",
        "model_gate_guard.py",
        "model_gate_tls.py",
        "model_gate_listener.py",
        "model_gate_door.py",
        "model_gate_auth.py",
        "model_gate_compat.py",
        "model_gate_placement.py",
        "model_gate_control_access.py",
        "model_gate_exec_harness.py",
        "model_gate_exec_entry.py",
        "model_gate_exec_registry.py",
        "model_gate_relay.py",
        "model_gate_relay_link.py",
        "model_gate_router.py",
        "model_gate_control.py",
        "model_gate_pause.py",
        "model_gate_managed.py",
        "model_gate_turns.py",
        "model_gate_heard.py",
        "model_gate_cloud.py",
    ):
        (copy / name).write_text(
            source.with_name(name).read_text(encoding="utf-8"), encoding="utf-8"
        )
    for helper in model_gate.PORT_SOURCES:
        shutil.copy(helper, copy)
    state = tmp_path / "state"
    state.mkdir()
    folder = ModelGateTls.ensure(tmp_path / "tls", NAMES)
    assert ModelGateTls.stage(folder, state)
    port = claim()
    process = subprocess.Popen(
        [
            sys.executable,
            "-I",
            "-S",  # no installed `dreamference`, as in the container (#3691)
            str(copy / "model_gate_service.py"),
            "--listen",
            f"127.0.0.1:{port}",
            "--upstream",
            "127.0.0.1:9",
            "--state",
            str(state),
        ],
        cwd=str(tmp_path),
        stderr=subprocess.PIPE,
        text=True,
    )
    context = ssl.create_default_context(cafile=str(folder / "ca.pem"))
    try:
        for _ in range(100):
            try:
                status, body, _ = ask(port, "/ragon/v1/ca.pem", context=context)
                break
            except OSError:
                time.sleep(0.05)
        else:
            pytest.fail("the gate never answered")
        assert (status, body) == (200, (folder / "ca.pem").read_bytes())
        status, body, _ = ask(port, "/ragon-gate")  # plain HTTP still answers on the same port
        assert json.loads(body)["tls"] is True
    finally:
        _, errors = end_process(process)
    assert "Traceback" not in errors


def test_the_node_info_advertises_accounts_only_when_the_node_opted_in(tls_gate):
    context = client_context(tls_gate)
    info = json.loads(ask(tls_gate["port"], "/ragon/v1/info", context=context)[1])
    assert info["accounts"] is False  # the fixture's node.json says nothing about accounts
    node = tls_gate["gate"] / "node.json"
    node.write_text(
        json.dumps({"node_id": "id-1", "name": "box", "accounts": True}), encoding="utf-8"
    )
    info = json.loads(ask(tls_gate["port"], "/ragon/v1/info", context=context)[1])
    assert info["accounts"] is True


def test_accounts_are_on_by_default_and_the_variable_and_the_toml_turn_them_off(
    tmp_path, monkeypatch
):
    from dreamference.node.node_settings import NodeSettings

    monkeypatch.setenv("HOME", str(tmp_path))
    monkeypatch.setenv("USERPROFILE", str(tmp_path))  # Windows resolves `~` from this
    monkeypatch.delenv("DREAMFERENCE_ACCOUNTS_ENABLED", raising=False)
    assert NodeSettings.accounts_enabled() is True  # on by default from 0.9.9
    config = tmp_path / ".config" / "dreamference" / "config.toml"
    config.parent.mkdir(parents=True)
    config.write_text("[accounts]\nenabled = false\n", encoding="utf-8")
    assert NodeSettings.accounts_enabled() is False
    monkeypatch.setenv("DREAMFERENCE_ACCOUNTS_ENABLED", "1")  # the variable beats the toml
    assert NodeSettings.accounts_enabled() is True
    monkeypatch.setenv("DREAMFERENCE_ACCOUNTS_ENABLED", "0")
    config.write_text("", encoding="utf-8")
    assert NodeSettings.accounts_enabled() is False
    monkeypatch.setenv("DREAMFERENCE_ACCOUNTS_ENABLED", "false")
    assert NodeSettings.accounts_enabled() is False
    monkeypatch.delenv("DREAMFERENCE_ACCOUNTS_ENABLED")
    assert NodeSettings.accounts_enabled() is True


def test_model_gate_service_count_plain_prunes_days_older_than_the_kept_window(
    tmp_path, monkeypatch
):
    """`count_plain` keeps only the newest seven UTC days of plain-HTTP counts."""
    import datetime as _dt

    from dreamference.vllm_server import model_gate_service as mgs

    service = ModelGateService(
        ("127.0.0.1", 0),
        ("127.0.0.1", 9),
        str(tmp_path),
    )
    old_days = [f"2026-01-{i:02d}" for i in range(1, 11)]
    service.plain_counts = dict.fromkeys(old_days, 3)
    service.plain_peers.add("10.0.0.1")
    # A UTC time that formats to 2026-02-01.
    fake_now = _dt.datetime(2026, 2, 1, 12, 0, 0, tzinfo=_dt.UTC)
    monkeypatch.setattr(
        mgs.time,
        "gmtime",
        lambda *args: fake_now.timetuple(),
    )
    service.count_plain("10.0.0.2")
    kept = set(service.plain_counts)
    assert "2026-02-01" in kept
    assert service.plain_counts["2026-02-01"] == 1
    assert len(kept) == mgs.PLAIN_DAYS_KEPT
    assert min(kept) == old_days[len(old_days) - mgs.PLAIN_DAYS_KEPT + 1]
    assert service.plain_peers == {"10.0.0.2"}
