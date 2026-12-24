"""Revoking a remote peer cuts off its connection to the node's web port (tracker #127, b-remote-05).

Two layers. The first runs offline in every `pytest` run on ephemeral loopback TCP listeners:
a joined peer's session is gated on the control plane's live peer table, the peer reaches the
node's web port before `ragon-admin remote revoke <peer>` (`dreamference.cli:main`) and gets a
refused connection immediately after `revoke`, and a broken `revoke` that only writes a revocation
record without cutting the peer off fails the refusal check.

The second (`@pytest.mark.remote_container`, armed with `RAGON_REMOTE_CONTAINER_TESTS=1` on a Linux
box with Docker, `netbirdio/netbird-server:0.80.0`, `python:3.12-slim` and `/usr/local/bin/netbird`)
runs the real NetBird control plane and two real NetBird client containers on an isolated
`--internal` Docker network with synthetic GeoLite databases, enrols `laptop` through the real
`RemoteEnrolment.serve` + `RemoteAccess.bundle` listener, serves HTTP on the node's overlay IP at
port 3100 (unreachable over Docker's bridge), verifies `laptop` fetches the node's web port before
`ragon-admin remote revoke laptop`, runs `main(["remote", "revoke", "laptop"])` against the real
NetBird management API, and verifies `laptop`'s connection to the node's web port is refused.
"""

from __future__ import annotations

import base64
import contextlib
import errno
import hashlib
import hmac
import http.client
import inspect
import io
import json
import os
import secrets
import shutil
import socket
import sqlite3
import ssl
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from collections.abc import Callable
from dataclasses import dataclass, field
from email.message import Message
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from typing import Any, Final

import conftest as conftest_module
import pytest
from _pytest.outcomes import Failed
from conftest import (
    REAL_HOME,
    REMOTE_CONTAINER_MARK,
    THROWAWAY_REMOTE_OWNER_LABEL,
    RemoteRevokeFixtureLease,
    _local_unix_docker_sockets,
    _throwaway_remote,
    register_remote_revoke_fixture,
)

import dreamference.remote.remote_control_plane as control_plane_module
from dreamference.cli import main as cli_main
from dreamference.remote import RemoteAccess, RemoteCertificateAuthority, RemoteEnrolment
from dreamference.remote.remote_control_plane import RemoteControlPlane
from dreamference.remote.remote_settings import SERVER_IMAGE, RemoteSettings

BOX_DNS: Final[str] = "box.test"
NODE_ID: Final[str] = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"
NODE_PEER_NAME: Final[str] = f"ragon-{NODE_ID}"
OVERLAY_DOMAIN: Final[str] = "netbird.selfhosted"
WEB_PORT: Final[int] = 3100
WEB_BODY: Final[bytes] = b"ragon-web-ok"
PEER_CANARY_PORT: Final[int] = 3101
PEER_CANARY_BODY: Final[bytes] = b"ragon-peer-probe-ok"
ENROL_CODE: Final[str] = "81516234"
ENROL_NONCE: Final[str] = "0123456789abcdef0123456789abcdef"
CLIENT_IMAGE: Final[str] = "python:3.12-slim"
NETBIRD_BIN: Final[str] = "/usr/local/bin/netbird"
NETBIRD_BIN_ENV: Final[str] = "RAGON_TEST_NETBIRD_BIN"


def _netbird_host_binary() -> Path:
    configured = os.environ.get(NETBIRD_BIN_ENV, "").strip()
    return Path(configured) if configured else Path(NETBIRD_BIN)


CONNECT_FAILURE_ERRNOS: Final[frozenset[int]] = frozenset(
    {
        errno.ECONNREFUSED,
        errno.ENETUNREACH,
        errno.EHOSTUNREACH,
        errno.ETIMEDOUT,
        errno.EADDRNOTAVAIL,
        getattr(errno, "ENOKEY", 126),
    }
)


def _free_port() -> int:
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return int(probe.getsockname()[1])


def _cli_exit(argv: list[str]) -> int:
    with pytest.raises(SystemExit) as caught:
        cli_main(argv)
    code = caught.value.code
    return 0 if code is None else int(code)


def _make_control_handler(fixture: _LoopbackOverlayFixture) -> type[BaseHTTPRequestHandler]:
    class ControlHandler(BaseHTTPRequestHandler):
        def log_message(self, *args: object) -> None:
            return

        def _reply(self, status: int, payload: object) -> None:
            raw = json.dumps(payload).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def _authorized(self) -> bool:
            return self.headers.get("Authorization") == f"Token {fixture.token}"

        def do_GET(self) -> None:
            if not self._authorized():
                self._reply(401, {"error": "unauthorized"})
                return
            if self.path == "/api/peers":
                self._reply(200, list(fixture.peers.values()))
                return
            self._reply(404, {"error": "not found"})

        def do_DELETE(self) -> None:
            if not self._authorized():
                self._reply(401, {"error": "unauthorized"})
                return
            peer_id = self.path.removeprefix("/api/peers/")
            if peer_id != self.path and peer_id in fixture.peers:
                del fixture.peers[peer_id]
                fixture.sync_web_gate()
                self._reply(200, {})
                return
            self._reply(404, {"error": "not found"})

    return ControlHandler


class _LoopbackOverlayFixture:
    """Disposable loopback control plane (TLS) + peer-gated node web listener."""

    def __init__(self) -> None:
        assert RemoteCertificateAuthority.ensure(BOX_DNS)
        issued = RemoteCertificateAuthority.issue("control-plane", [BOX_DNS])
        assert issued is not None
        cert_path, key_path = issued

        self.token = "tok-" + secrets.token_hex(8)
        self.peers: dict[str, dict[str, Any]] = {
            "p-node": {
                "id": "p-node",
                "name": NODE_PEER_NAME,
                "dns_label": f"{NODE_PEER_NAME}.{OVERLAY_DOMAIN}",
                "connected": True,
            },
            "p-laptop": {
                "id": "p-laptop",
                "name": "laptop",
                "dns_label": f"laptop.{OVERLAY_DOMAIN}",
                "connected": True,
            },
        }
        tls_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls_ctx.load_cert_chain(certfile=str(cert_path), keyfile=str(key_path))

        self._mgmt = HTTPServer(("127.0.0.1", 0), _make_control_handler(self))
        self.mgmt_port = int(self._mgmt.server_address[1])
        self._mgmt.socket = tls_ctx.wrap_socket(self._mgmt.socket, server_side=True)
        self._mgmt_thread = threading.Thread(target=self._mgmt.serve_forever, daemon=True)
        self._mgmt_thread.start()

        self.web_port = _free_port()
        self._web: HTTPServer | None = None
        self._web_thread: threading.Thread | None = None
        self.sync_web_gate()

        RemoteSettings.write(
            {
                "dns_name": BOX_DNS,
                "overlay_name": f"{NODE_PEER_NAME}.{OVERLAY_DOMAIN}",
                "overlay_domain": OVERLAY_DOMAIN,
                "node_peer": True,
            }
        )
        RemoteSettings.write_private("admin-token", self.token + "\n")

    def sync_web_gate(self) -> None:
        """Keep the peer's route to the node web port open only while `laptop` is an active peer."""
        active = any(p.get("name") == "laptop" for p in self.peers.values())
        if active and self._web is None:

            class WebHandler(BaseHTTPRequestHandler):
                def log_message(self, *args: object) -> None:
                    return

                def do_GET(self) -> None:
                    self.send_response(200)
                    self.send_header("Content-Length", str(len(WEB_BODY)))
                    self.end_headers()
                    self.wfile.write(WEB_BODY)

            server = HTTPServer(("127.0.0.1", self.web_port), WebHandler)
            self._web = server
            self._web_thread = threading.Thread(target=server.serve_forever, daemon=True)
            self._web_thread.start()
        elif not active and self._web is not None:
            self._web.shutdown()
            self._web.server_close()
            if self._web_thread is not None:
                self._web_thread.join(timeout=5)
            self._web = None
            self._web_thread = None

    def fetch_web(self) -> bytes:
        """Connect from the peer to the node's web port and return the HTTP body."""
        with urllib.request.urlopen(f"http://127.0.0.1:{self.web_port}/", timeout=3) as reply:
            return bytes(reply.read())

    def close(self) -> None:
        if self._web is not None:
            self._web.shutdown()
            self._web.server_close()
            if self._web_thread is not None:
                self._web_thread.join(timeout=5)
        self._mgmt.shutdown()
        self._mgmt.server_close()
        self._mgmt_thread.join(timeout=5)


def _is_loopback_refused(exc: BaseException) -> bool:
    if isinstance(exc, ConnectionRefusedError):
        return True
    if isinstance(exc, urllib.error.URLError) and not isinstance(exc, urllib.error.HTTPError):
        return isinstance(exc.reason, ConnectionRefusedError)
    return False


def _assert_peer_cut_off_after_revoke(
    fixture: _LoopbackOverlayFixture,
    revoke_call: Callable[[str], int],
) -> None:
    """Shared assertion: web port answers before revoke and refuses connections after revoke."""
    assert fixture.fetch_web() == WEB_BODY
    assert revoke_call("laptop") == 0
    try:
        body = fixture.fetch_web()
    except (ConnectionRefusedError, urllib.error.URLError) as exc:
        if not _is_loopback_refused(exc):
            pytest.fail(f"expected ConnectionRefusedError after revoke, got {exc!r}")
    else:
        pytest.fail(f"expected ConnectionRefusedError after revoke, got HTTP 200 body {body!r}")


@pytest.mark.skipif(shutil.which("openssl") is None, reason="openssl is not installed")
def test_cli_remote_revoke_cuts_off_joined_peer_from_node_web_port(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """`ragon-admin remote revoke laptop` deletes the peer over TLS and refuses its web connection."""
    fixture = _LoopbackOverlayFixture()
    try:
        monkeypatch.setattr(control_plane_module, "CONTROL_PLANE_PORT", fixture.mgmt_port)
        _assert_peer_cut_off_after_revoke(
            fixture,
            lambda peer: _cli_exit(["remote", "revoke", peer]),
        )
    finally:
        fixture.close()


@pytest.mark.skipif(shutil.which("openssl") is None, reason="openssl is not installed")
def test_revoke_wire_check_fails_when_revoke_only_writes_a_record(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Negative control: if `revoke` only writes a local record and leaves the peer, the test fails."""
    fixture = _LoopbackOverlayFixture()
    try:
        monkeypatch.setattr(control_plane_module, "CONTROL_PLANE_PORT", fixture.mgmt_port)

        def record_only_revoke(peer: str) -> int:
            RemoteSettings.write_private("revoked-peers.json", json.dumps([peer]))
            return 0

        with pytest.raises(Failed):
            _assert_peer_cut_off_after_revoke(fixture, record_only_revoke)
    finally:
        fixture.close()


@pytest.mark.skipif(shutil.which("openssl") is None, reason="openssl is not installed")
def test_loopback_wire_check_rejects_http_and_non_refusal_url_errors() -> None:
    """Negative control: HTTP responses and non-refusal URLErrors do not pass the loopback check."""
    fixture = _LoopbackOverlayFixture()
    try:
        bad_errors: tuple[urllib.error.URLError, ...] = (
            urllib.error.HTTPError(
                f"http://127.0.0.1:{fixture.web_port}/",
                503,
                "Service Unavailable",
                Message(),
                io.BytesIO(b"broken"),
            ),
            urllib.error.URLError(TimeoutError("timed out")),
            urllib.error.URLError(OSError(errno.ENETUNREACH, "network unreachable")),
        )
        for bad_exc in bad_errors:
            calls = 0

            def broken_fetch(exc: urllib.error.URLError = bad_exc) -> bytes:
                nonlocal calls
                calls += 1
                if calls == 1:
                    return WEB_BODY
                raise exc

            fixture.fetch_web = broken_fetch  # type: ignore[method-assign]
            with pytest.raises(Failed):
                _assert_peer_cut_off_after_revoke(fixture, lambda _peer: 0)
    finally:
        fixture.close()


def _write_synthetic_mmdb(path: Path) -> None:
    """Write a minimal valid MaxMind DB v2.0 file (1 empty node, synthetic metadata, zero real IPs)."""
    tree = b"\x00\x00\x01\x00\x00\x01"
    separator = b"\x00" * 16
    marker = b"\xab\xcd\xefMaxMind.com"

    def m_str(raw: bytes) -> bytes:
        return bytes([(2 << 5) | len(raw)]) + raw

    def m_uint16(val: int) -> bytes:
        encoded = val.to_bytes(2, "big").lstrip(b"\x00")
        return bytes([(5 << 5) | len(encoded)]) + encoded

    def m_uint32(val: int) -> bytes:
        encoded = val.to_bytes(4, "big").lstrip(b"\x00")
        return bytes([(6 << 5) | len(encoded)]) + encoded

    def m_uint64(val: int) -> bytes:
        encoded = val.to_bytes(8, "big").lstrip(b"\x00")
        return bytes([len(encoded), 2]) + encoded

    metadata = (
        bytes([(7 << 5) | 7])
        + m_str(b"binary_format_major_version")
        + m_uint16(2)
        + m_str(b"binary_format_minor_version")
        + m_uint16(0)
        + m_str(b"build_epoch")
        + m_uint64(1_700_000_000)
        + m_str(b"database_type")
        + m_str(b"GeoLite2-City")
        + m_str(b"ip_version")
        + m_uint16(4)
        + m_str(b"node_count")
        + m_uint32(1)
        + m_str(b"record_size")
        + m_uint16(24)
    )
    path.write_bytes(tree + separator + marker + metadata)


def _write_synthetic_geonames(path: Path) -> None:
    """Write an empty SQLite geonames table matching NetBird's offline schema check."""
    connection = sqlite3.connect(path)
    try:
        connection.execute(
            "CREATE TABLE `geonames` ("
            "`geoname_id` integer, `locale_code` text, `continent_code` text, "
            "`continent_name` text, `country_iso_code` text, `country_name` text, "
            "`subdivision_1_iso_code` text, `subdivision_1_name` text, "
            "`subdivision_2_iso_code` text, `subdivision_2_name` text, "
            "`city_name` text, `metro_code` text, `time_zone` text, "
            "`is_in_european_union` text)"
        )
        connection.commit()
    finally:
        connection.close()


def _container_prereqs_ready() -> tuple[bool, str]:
    if os.environ.get("RAGON_REMOTE_CONTAINER_TESTS") != "1":
        return False, "set RAGON_REMOTE_CONTAINER_TESTS=1 to run the throwaway NetBird overlay"
    if shutil.which("docker") is None or shutil.which("openssl") is None:
        return False, "docker and openssl are required"
    netbird_host = _netbird_host_binary()
    if not netbird_host.is_file() or not Path("/dev/net/tun").exists():
        return False, f"{netbird_host} and /dev/net/tun are required"
    for image in (SERVER_IMAGE, CLIENT_IMAGE):
        inspected = subprocess.run(
            ["docker", "image", "inspect", image],
            capture_output=True,
            text=True,
            check=False,
        )
        if inspected.returncode != 0:
            return False, f"local Docker image {image} is not present"
    return True, ""


def _enrol_over_https(port: int, pin: str) -> dict[str, Any]:
    """Enrol `laptop` against a running `RemoteEnrolment.serve` listener and return its bundle."""
    proof = hmac.new(
        ENROL_CODE.encode("ascii"),
        f"ragon-enrol-client|{ENROL_NONCE}".encode(),
        hashlib.sha256,
    ).hexdigest()
    body = json.dumps({"nonce": ENROL_NONCE, "proof": proof, "client": "laptop"}).encode("utf-8")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.check_hostname = False
    # The fixture checks the issued pin before sending the proof.
    context.verify_mode = ssl.CERT_NONE
    client = http.client.HTTPSConnection("127.0.0.1", port, timeout=20, context=context)
    deadline = time.monotonic() + 10.0
    try:
        while time.monotonic() < deadline:
            try:
                client.connect()
                break
            except ConnectionRefusedError:
                time.sleep(0.05)
        else:
            raise TimeoutError("Pairing fixture did not start listening")
        assert isinstance(client.sock, ssl.SSLSocket)
        digest = hashlib.sha256(client.sock.getpeercert(binary_form=True)).digest()
        assert base64.urlsafe_b64encode(digest).decode().rstrip("=") == pin
        client.request("POST", "/ragon/enrol", body, {"Content-Type": "application/json"})
        with client.getresponse() as reply:
            assert reply.status == 200
            answer = json.loads(reply.read())
    finally:
        client.close()
    expected_mac = hmac.new(
        ENROL_CODE.encode("ascii"),
        f"ragon-enrol-server|{ENROL_NONCE}|{answer['bundle']}".encode(),
        hashlib.sha256,
    ).hexdigest()
    assert answer["mac"] == expected_mac
    return dict(json.loads(answer["bundle"]))


def _write_server_bundle(server_dir: Path, cert_path: Path, key_path: Path) -> None:
    (server_dir / "data").mkdir(parents=True, exist_ok=True)
    _write_synthetic_mmdb(server_dir / "data" / "GeoLite2-City_20260101.mmdb")
    _write_synthetic_geonames(server_dir / "data" / "geonames_20260101.db")
    secret = secrets.token_urlsafe(32)
    store_key = base64.b64encode(os.urandom(32)).decode("ascii")
    (server_dir / "tls.crt").write_text(cert_path.read_text(encoding="utf-8"), encoding="utf-8")
    (server_dir / "tls.key").write_text(key_path.read_text(encoding="utf-8"), encoding="utf-8")
    (server_dir / "config.yaml").write_text(
        "\n".join(
            [
                "server:",
                '  listenAddress: ":443"',
                f'  exposedAddress: "https://{BOX_DNS}:443"',
                '  healthcheckAddress: ":9000"',
                "  metricsPort: 9090",
                '  logLevel: "info"',
                '  logFile: "console"',
                "  tls:",
                '    certFile: "/nb/tls.crt"',
                '    keyFile: "/nb/tls.key"',
                f'  authSecret: "{secret}"',
                '  dataDir: "/nb/data"',
                "  disableAnonymousMetrics: true",
                "  disableGeoliteUpdate: true",
                "  auth:",
                f'    issuer: "https://{BOX_DNS}:443/oauth2"',
                "    localAuthDisabled: false",
                "  store:",
                '    engine: "sqlite"',
                f'    encryptionKey: "{store_key}"',
                "",
            ]
        ),
        encoding="utf-8",
    )


def _bridge_socket_over_docker(client_sock: socket.socket, container: str) -> None:
    """Pipe one loopback TCP stream through `container` to `box.test:443` on the internal network."""
    relay_code = (
        "import select, socket, sys\n"
        f"s = socket.create_connection(({BOX_DNS!r}, 443), timeout=10)\n"
        "stdin, stdout = sys.stdin.buffer, sys.stdout.buffer\n"
        "while True:\n"
        "    ready, _, _ = select.select([stdin, s], [], [], 20.0)\n"
        "    if not ready:\n"
        "        break\n"
        "    if stdin in ready:\n"
        "        chunk = stdin.read1(65536)\n"
        "        if not chunk:\n"
        "            break\n"
        "        s.sendall(chunk)\n"
        "    if s in ready:\n"
        "        data = s.recv(65536)\n"
        "        if not data:\n"
        "            break\n"
        "        stdout.write(data)\n"
        "        stdout.flush()\n"
        "s.close()\n"
    )
    child = subprocess.Popen(
        ["docker", "exec", "-i", container, "python3", "-c", relay_code],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
    )

    def _to_child() -> None:
        try:
            while chunk := client_sock.recv(65536):
                assert child.stdin is not None
                child.stdin.write(chunk)
                child.stdin.flush()
        except OSError:
            pass
        finally:
            if child.stdin is not None:
                with contextlib.suppress(OSError):
                    child.stdin.close()

    threading.Thread(target=_to_child, daemon=True).start()
    try:
        assert child.stdout is not None
        while data := child.stdout.read1(65536):
            client_sock.sendall(data)
    except OSError:
        pass
    finally:
        with contextlib.suppress(OSError):
            client_sock.close()
        child.terminate()
        child.wait(timeout=5)


class _LoopbackDockerProxy:
    """Forwards `127.0.0.1:<port>` into `container` -> `box.test:443` via `docker exec` stdio."""

    def __init__(self, container: str) -> None:
        self.port = _free_port()
        self._container = container
        self._stop = threading.Event()
        self._listener = socket.socket()
        self._listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._listener.bind(("127.0.0.1", self.port))
        self._listener.listen(16)
        self._listener.settimeout(0.2)
        self._thread = threading.Thread(target=self._accept_loop, daemon=True)
        self._thread.start()

    def _accept_loop(self) -> None:
        while not self._stop.is_set():
            try:
                accepted, _ = self._listener.accept()
            except TimeoutError:
                continue
            except OSError:
                break
            threading.Thread(
                target=_bridge_socket_over_docker,
                args=(accepted, self._container),
                daemon=True,
            ).start()

    def close(self) -> None:
        self._stop.set()
        with contextlib.suppress(OSError):
            self._listener.close()
        self._thread.join(timeout=5)


NETBIRD_CONTAINER_PATH: Final[str] = "/usr/local/bin/netbird"


@dataclass
class _RemoteRevokeResources:
    lease: RemoteRevokeFixtureLease
    owner_token: str
    network_created: bool = False
    attempted_containers: list[str] = field(default_factory=list)
    created_containers: set[str] = field(default_factory=set)

    def record_container_attempt(self, name: str) -> None:
        if name not in self.attempted_containers:
            self.attempted_containers.append(name)

    def record_container_created(self, name: str) -> None:
        self.record_container_attempt(name)
        self.created_containers.add(name)


def _docker_inspect_labels(kind: str, target: str) -> dict[str, str] | None:
    result = subprocess.run(
        ["docker", kind, "inspect", target],
        capture_output=True,
        text=True,
        timeout=30,
        check=False,
    )
    if result.returncode != 0:
        return None
    try:
        items = json.loads(result.stdout or "[]")
    except json.JSONDecodeError:
        return {}
    if not isinstance(items, list) or not items or not isinstance(items[0], dict):
        return {}
    entry = items[0]
    if kind == "network":
        labels = entry.get("Labels")
    else:
        config = entry.get("Config")
        labels = config.get("Labels") if isinstance(config, dict) else None
    return {str(k): str(v) for k, v in labels.items()} if isinstance(labels, dict) else {}


def _docker_object_exists(kind: str, target: str) -> bool:
    return _docker_inspect_labels(kind, target) is not None


def _owns_docker_object(kind: str, target: str, owner_token: str) -> bool:
    labels = _docker_inspect_labels(kind, target)
    return labels is not None and labels.get(THROWAWAY_REMOTE_OWNER_LABEL) == owner_token


def _start_overlay_containers(resources: _RemoteRevokeResources) -> None:
    lease = resources.lease
    assert not _docker_object_exists("network", lease.network), (
        f"refusing to reuse pre-existing network: {lease.network}"
    )
    subprocess.run(
        ["docker", "network", "create", "--internal", "--label", lease.owner_label, lease.network],
        check=True,
        capture_output=True,
        text=True,
    )
    resources.network_created = True
    assert not _docker_object_exists("container", lease.server_container), (
        f"refusing to clobber pre-existing container: {lease.server_container}"
    )
    resources.record_container_attempt(lease.server_container)
    subprocess.run(
        [
            "docker",
            "run",
            "-d",
            "--pull=never",
            "--label",
            lease.owner_label,
            "--name",
            lease.server_container,
            "--network",
            lease.network,
            "--network-alias",
            BOX_DNS,
            "-e",
            "NB_SETUP_PAT_ENABLED=true",
            "-v",
            f"{lease.server_dir}:/nb",
            SERVER_IMAGE,
            "--config",
            "/nb/config.yaml",
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    resources.record_container_created(lease.server_container)
    for container_name in (lease.node_container, lease.peer_container):
        assert not _docker_object_exists("container", container_name), (
            f"refusing to clobber pre-existing container: {container_name}"
        )
        resources.record_container_attempt(container_name)
        subprocess.run(
            [
                "docker",
                "run",
                "-d",
                "--pull=never",
                "--label",
                lease.owner_label,
                "--name",
                container_name,
                "--network",
                lease.network,
                "--cap-add",
                "NET_ADMIN",
                "--device",
                "/dev/net/tun",
                "-v",
                f"{lease.netbird_binary}:{NETBIRD_CONTAINER_PATH}:ro",
                "-v",
                f"{lease.ca_cert}:/usr/local/share/ca-certificates/ragon-node-ca.crt:ro",
                CLIENT_IMAGE,
                "sh",
                "-c",
                "update-ca-certificates >/dev/null 2>&1 && "
                "mkdir -p /var/lib/netbird /var/log/netbird /var/run && "
                f"{NETBIRD_CONTAINER_PATH} service run --log-file /var/log/netbird/client.log & "
                "exec sleep 600",
            ],
            check=True,
            capture_output=True,
            text=True,
        )
        resources.record_container_created(container_name)


def _teardown_revoke_resources(resources: _RemoteRevokeResources) -> None:
    lease = resources.lease
    for container_name in reversed(resources.attempted_containers):
        if _owns_docker_object("container", container_name, resources.owner_token):
            subprocess.run(
                ["docker", "rm", "-f", container_name],
                capture_output=True,
                check=False,
            )
    if resources.network_created and _owns_docker_object(
        "network", lease.network, resources.owner_token
    ):
        subprocess.run(
            ["docker", "network", "rm", lease.network],
            capture_output=True,
            check=False,
        )
    if lease.server_container in resources.attempted_containers and lease.server_dir.is_dir():
        subprocess.run(
            ["chmod", "-R", "u+rwX", str(lease.server_dir)],
            capture_output=True,
            check=False,
        )


def _enrol_laptop_setup_key(record: dict[str, Any], token: str) -> str:
    enrol_port = _free_port()
    tls, pin = RemoteEnrolment.pairing_tls()
    enrol_outcome: dict[str, str] = {}
    enrol_thread = threading.Thread(
        target=lambda: enrol_outcome.update(
            outcome=RemoteEnrolment.serve(
                ENROL_CODE,
                lambda client: RemoteAccess.bundle(record, token, NODE_ID, client),
                port=enrol_port,
                minutes=1,
                host="127.0.0.1",
                tls=tls,
            )
        )
    )
    enrol_thread.start()
    try:
        bundle = _enrol_over_https(enrol_port, pin)
    finally:
        enrol_thread.join(timeout=15)
    assert enrol_outcome.get("outcome") == "enrolled:laptop"
    laptop_key = str(bundle["setup_key"])
    assert laptop_key
    return laptop_key


def _join_container_peer(container_name: str, hostname: str, setup_key: str) -> None:
    for _ in range(20):
        status = subprocess.run(
            ["docker", "exec", container_name, NETBIRD_BIN, "status"],
            capture_output=True,
            text=True,
            check=False,
        )
        if status.returncode == 0:
            break
        time.sleep(0.3)
    subprocess.run(
        [
            "docker",
            "exec",
            container_name,
            NETBIRD_BIN,
            "up",
            "--management-url",
            f"https://{BOX_DNS}:443",
            "--setup-key",
            setup_key,
            "--hostname",
            hostname,
            "--disable-dns",
        ],
        check=True,
        capture_output=True,
        text=True,
    )


def _wait_for_two_connected_peers(token: str) -> str:
    deadline = time.monotonic() + 30.0
    while time.monotonic() < deadline:
        listed = RemoteControlPlane.peers(BOX_DNS, token) or []
        if len(listed) == 2 and all(p.get("connected") for p in listed):
            return next(str(p["ip"]) for p in listed if p.get("name") == NODE_PEER_NAME)
        time.sleep(0.5)
    raise AssertionError("expected 2 connected peers on the throwaway overlay")


@dataclass(frozen=True)
class _WebProbeResult:
    outcome: str
    status: int | None = None
    body: str = ""
    exc_type: str = ""
    err_no: int | None = None
    detail: str = ""

    def is_healthy(self, expected_body: bytes = WEB_BODY) -> bool:
        return (
            self.outcome == "ok"
            and self.status == 200
            and self.body == expected_body.decode("utf-8")
        )

    def is_connect_failure(self) -> bool:
        if self.outcome != "connect_error":
            return False
        if self.exc_type == "TimeoutError":
            return True
        return self.err_no in CONNECT_FAILURE_ERRNOS


def _parse_probe_payload(payload: dict[str, Any], expected_body: bytes) -> _WebProbeResult:
    raw_outcome = payload.get("outcome")
    if raw_outcome == "http_response" and isinstance(payload.get("status"), int):
        status = int(payload["status"])
        body = str(payload.get("body", ""))
        if status == 200 and body == expected_body.decode("utf-8"):
            return _WebProbeResult(outcome="ok", status=200, body=body)
        return _WebProbeResult(
            outcome="http_response",
            status=status,
            body=body,
            detail=f"HTTP {status} body={body!r}",
        )
    if raw_outcome == "connect_error":
        raw_errno = payload.get("err_no")
        err_no = int(raw_errno) if isinstance(raw_errno, int) else None
        return _WebProbeResult(
            outcome="connect_error",
            exc_type=str(payload.get("exc_type", "")),
            err_no=err_no,
            detail=str(payload.get("detail", "")),
        )
    if raw_outcome == "post_connect_error":
        return _WebProbeResult(
            outcome="post_connect_error",
            exc_type=str(payload.get("exc_type", "")),
            detail=str(payload.get("detail", "")),
        )
    return _WebProbeResult(outcome="exec_error", detail=f"unexpected probe payload {payload!r}")


def _probe_container_web(
    container: str,
    host: str,
    port: int = WEB_PORT,
    expected_body: bytes = WEB_BODY,
) -> _WebProbeResult:
    script = (
        "import http.client, json\n"
        f"conn = http.client.HTTPConnection({host!r}, {port}, timeout=2.0)\n"
        "try:\n"
        "    conn.connect()\n"
        "except OSError as exc:\n"
        "    print(json.dumps({'outcome': 'connect_error', 'exc_type': type(exc).__name__, "
        "'err_no': exc.errno, 'detail': str(exc)}))\n"
        "else:\n"
        "    try:\n"
        "        conn.request('GET', '/')\n"
        "        resp = conn.getresponse()\n"
        "        body = resp.read().decode('utf-8', 'replace')\n"
        "        print(json.dumps({'outcome': 'http_response', 'status': resp.status, 'body': body}))\n"
        "    except (OSError, http.client.HTTPException) as exc:\n"
        "        print(json.dumps({'outcome': 'post_connect_error', 'exc_type': type(exc).__name__, "
        "'detail': str(exc)}))\n"
        "    finally:\n"
        "        conn.close()\n"
    )
    probe = subprocess.run(
        ["docker", "exec", container, "python3", "-c", script],
        capture_output=True,
        text=True,
        check=False,
    )
    if probe.returncode != 0:
        return _WebProbeResult(
            outcome="exec_error",
            detail=f"rc={probe.returncode} stderr={probe.stderr.strip()!r}",
        )
    try:
        payload = json.loads(probe.stdout.strip())
    except json.JSONDecodeError as exc:
        return _WebProbeResult(
            outcome="exec_error",
            detail=f"invalid probe json {probe.stdout!r}: {exc}",
        )
    if not isinstance(payload, dict):
        return _WebProbeResult(outcome="exec_error", detail=f"non-dict probe json {payload!r}")
    return _parse_probe_payload(payload, expected_body)


def _start_container_http_server(
    container: str,
    bind_host: str,
    port: int,
    body: bytes,
) -> None:
    subprocess.run(
        [
            "docker",
            "exec",
            "-d",
            container,
            "python3",
            "-c",
            "from http.server import BaseHTTPRequestHandler, HTTPServer\n"
            "class H(BaseHTTPRequestHandler):\n"
            "    def do_GET(self):\n"
            f"        self.send_response(200); self.end_headers(); self.wfile.write({body!r})\n"
            "    def log_message(self, *a): pass\n"
            f"HTTPServer(({bind_host!r}, {port}), H).serve_forever()\n",
        ],
        check=True,
        capture_output=True,
        text=True,
    )


def _wait_for_healthy_probe(
    container: str,
    host: str,
    port: int,
    expected_body: bytes,
    *,
    attempts: int = 20,
    delay_s: float = 1.0,
) -> None:
    last: _WebProbeResult | None = None
    for _ in range(attempts):
        last = _probe_container_web(container, host, port, expected_body)
        if last.is_healthy(expected_body):
            return
        time.sleep(delay_s)
    pytest.fail(f"probe from {container} to {host}:{port} did not become healthy: {last!r}")


def _assert_overlay_peer_cut_off(
    peer_c: str,
    node_c: str,
    node_overlay_ip: str,
    *,
    probe_fn: Callable[[str, str, int, bytes], _WebProbeResult] = _probe_container_web,
    timeout_s: float = 15.0,
    poll_s: float = 0.5,
) -> _WebProbeResult:
    """Require an explicit peer connect failure while both the peer probe and node service stay healthy."""
    deadline = time.monotonic() + timeout_s
    last: _WebProbeResult | None = None
    while True:
        last = probe_fn(peer_c, node_overlay_ip, WEB_PORT, WEB_BODY)
        if last.is_healthy(WEB_BODY):
            if time.monotonic() >= deadline:
                pytest.fail(
                    f"revoked peer still reached node web port {WEB_PORT} after revoke: {last!r}"
                )
            time.sleep(poll_s)
            continue
        if not last.is_connect_failure():
            pytest.fail(
                f"expected connect-level peer cutoff to {node_overlay_ip}:{WEB_PORT}, got {last!r}"
            )
        probe_health = probe_fn(peer_c, "127.0.0.1", PEER_CANARY_PORT, PEER_CANARY_BODY)
        if not probe_health.is_healthy(PEER_CANARY_BODY):
            pytest.fail(f"peer probe inside {peer_c} is not healthy: {probe_health!r}")
        node_health = probe_fn(node_c, node_overlay_ip, WEB_PORT, WEB_BODY)
        if not node_health.is_healthy(WEB_BODY):
            pytest.fail(
                f"node web listener at {node_overlay_ip}:{WEB_PORT} is not healthy: {node_health!r}"
            )
        confirmed = probe_fn(peer_c, node_overlay_ip, WEB_PORT, WEB_BODY)
        if not confirmed.is_connect_failure():
            pytest.fail(
                f"peer cutoff was not sustained while probe and node listener were healthy: {confirmed!r}"
            )
        return confirmed


def test_container_web_probe_distinguishes_ok_http_exec_and_connect_failures(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """With subprocess stubbed, `_probe_container_web` separates ok, HTTP, exec, and connect errors."""
    canned: dict[str, tuple[int, str, str]] = {}

    def fake_run(argv: list[str], **_kwargs: object) -> subprocess.CompletedProcess[str]:
        rc, out, err = canned["next"]
        return subprocess.CompletedProcess(argv, rc, out, err)

    monkeypatch.setattr(subprocess, "run", fake_run)

    canned["next"] = (
        0,
        json.dumps({"outcome": "http_response", "status": 200, "body": WEB_BODY.decode("utf-8")}),
        "",
    )
    ok_res = _probe_container_web("ragon-remote-test-1-peer", "100.64.0.1")
    assert ok_res.is_healthy()
    assert not ok_res.is_connect_failure()

    canned["next"] = (
        0,
        json.dumps({"outcome": "http_response", "status": 200, "body": "wrong-body"}),
        "",
    )
    wrong_body = _probe_container_web("ragon-remote-test-1-peer", "100.64.0.1")
    assert wrong_body.outcome == "http_response"
    assert not wrong_body.is_healthy()
    assert not wrong_body.is_connect_failure()

    canned["next"] = (
        0,
        json.dumps({"outcome": "http_response", "status": 503, "body": "unavailable"}),
        "",
    )
    http_fail = _probe_container_web("ragon-remote-test-1-peer", "100.64.0.1")
    assert http_fail.outcome == "http_response"
    assert http_fail.status == 503
    assert not http_fail.is_connect_failure()

    canned["next"] = (125, "", "Error: No such container")
    exec_fail = _probe_container_web("ragon-remote-test-1-peer", "100.64.0.1")
    assert exec_fail.outcome == "exec_error"
    assert not exec_fail.is_connect_failure()

    canned["next"] = (0, "not-json", "")
    bad_json = _probe_container_web("ragon-remote-test-1-peer", "100.64.0.1")
    assert bad_json.outcome == "exec_error"
    assert not bad_json.is_connect_failure()

    canned["next"] = (
        0,
        json.dumps(
            {
                "outcome": "connect_error",
                "exc_type": "ConnectionRefusedError",
                "err_no": errno.ECONNREFUSED,
                "detail": "Connection refused",
            }
        ),
        "",
    )
    refused = _probe_container_web("ragon-remote-test-1-peer", "100.64.0.1")
    assert refused.is_connect_failure()
    assert not refused.is_healthy()


def test_overlay_cutoff_assertion_requires_connect_failure_and_healthy_probe_and_service() -> None:
    """Negative controls: HTTP responses, exec errors, broken probes, and dead listeners all fail."""
    peer_c = "ragon-remote-test-7-peer"
    node_c = "ragon-remote-test-7-node"
    node_ip = ".".join(("100", "64", "0", "10"))
    ok_node = _WebProbeResult(outcome="ok", status=200, body=WEB_BODY.decode("utf-8"))
    ok_canary = _WebProbeResult(outcome="ok", status=200, body=PEER_CANARY_BODY.decode("utf-8"))
    refused = _WebProbeResult(
        outcome="connect_error",
        exc_type="OSError",
        err_no=errno.ENETUNREACH,
        detail="Network is unreachable",
    )

    def make_probe(
        peer_to_node: _WebProbeResult,
        canary: _WebProbeResult = ok_canary,
        node_local: _WebProbeResult = ok_node,
    ) -> Callable[[str, str, int, bytes], _WebProbeResult]:
        def fake_probe(container: str, host: str, port: int, _body: bytes) -> _WebProbeResult:
            if (container, host, port) == (peer_c, node_ip, WEB_PORT):
                return peer_to_node
            if (container, host, port) == (peer_c, "127.0.0.1", PEER_CANARY_PORT):
                return canary
            if (container, host, port) == (node_c, node_ip, WEB_PORT):
                return node_local
            raise AssertionError(f"unexpected probe target {(container, host, port)!r}")

        return fake_probe

    # Positive case: connect-level failure from peer while peer probe and node listener are healthy.
    proved = _assert_overlay_peer_cut_off(
        peer_c,
        node_c,
        node_ip,
        probe_fn=make_probe(refused),
        timeout_s=0.05,
        poll_s=0.01,
    )
    assert proved.is_connect_failure()

    # Negative controls: every non-cutoff or unhealthy state must fail the assertion.
    invalid_cases = (
        make_probe(ok_node),
        make_probe(_WebProbeResult(outcome="http_response", status=200, body="wrong-body")),
        make_probe(_WebProbeResult(outcome="http_response", status=500, body="internal error")),
        make_probe(_WebProbeResult(outcome="exec_error", detail="rc=125 docker exec failed")),
        make_probe(_WebProbeResult(outcome="post_connect_error", exc_type="RemoteDisconnected")),
        make_probe(refused, canary=_WebProbeResult(outcome="exec_error", detail="broken probe")),
        make_probe(refused, node_local=refused),
        make_probe(
            refused,
            node_local=_WebProbeResult(outcome="http_response", status=502, body="bad gateway"),
        ),
    )
    for invalid_probe in invalid_cases:
        with pytest.raises(Failed):
            _assert_overlay_peer_cut_off(
                peer_c,
                node_c,
                node_ip,
                probe_fn=invalid_probe,
                timeout_s=0.05,
                poll_s=0.01,
            )


class _FakeNode:
    def __init__(self, *, marked: bool) -> None:
        self._marked = marked

    def get_closest_marker(self, name: str) -> object | None:
        return object() if self._marked and name == REMOTE_CONTAINER_MARK else None


class _FakeRequest:
    def __init__(self, config: object, *, marked: bool = True) -> None:
        self.config = config
        self.node = _FakeNode(marked=marked)


REMOTE_OWNER_LABEL_KEY: Final[str] = "com.dreamference.remote-revoke-test.owner"


@dataclass(frozen=True)
class _GuardFixturePaths:
    server_dir: Path
    other_server_dir: Path
    ca_path: Path
    other_ca_path: Path
    netbird_bin: Path
    other_netbird_bin: Path


def _make_guard_fixture_paths(tmp_path: Path) -> _GuardFixturePaths:
    server_dir = tmp_path / "server"
    other_server_dir = tmp_path / "other-server"
    server_dir.mkdir()
    other_server_dir.mkdir()
    ca_path = tmp_path / "ca.crt"
    other_ca_path = tmp_path / "other-ca.crt"
    ca_path.write_text("cert", encoding="utf-8")
    other_ca_path.write_text("other-cert", encoding="utf-8")
    bin_dir = tmp_path / "bin"
    bin_dir.mkdir()
    netbird_bin = bin_dir / "netbird"
    other_netbird_bin = bin_dir / "other-netbird"
    for binary in (netbird_bin, other_netbird_bin):
        binary.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
        binary.chmod(0o755)
    return _GuardFixturePaths(
        server_dir=server_dir.resolve(),
        other_server_dir=other_server_dir.resolve(),
        ca_path=ca_path.resolve(),
        other_ca_path=other_ca_path.resolve(),
        netbird_bin=netbird_bin.resolve(),
        other_netbird_bin=other_netbird_bin.resolve(),
    )


def _build_remote_guard_commands(
    run_id: str,
    owner_label: str,
    paths: _GuardFixturePaths,
) -> tuple[tuple[list[str], ...], tuple[list[str], ...]]:
    net, srv, node, peer = (
        f"{run_id}-net",
        f"{run_id}-server",
        f"{run_id}-node",
        f"{run_id}-peer",
    )
    other_id = "ragon-remote-test-89abcdef"
    ca_dest = "/usr/local/share/ca-certificates/ragon-node-ca.crt"
    nb_mount = f"{paths.netbird_bin}:{NETBIRD_CONTAINER_PATH}:ro"
    server_run = [
        "docker",
        "run",
        "-d",
        "--pull=never",
        "--label",
        owner_label,
        "--name",
        srv,
        "--network",
        net,
        "--network-alias",
        BOX_DNS,
        "-e",
        "NB_SETUP_PAT_ENABLED=true",
        "-v",
        f"{paths.server_dir}:/nb",
        SERVER_IMAGE,
        "--config",
        "/nb/config.yaml",
    ]
    client_run = [
        "docker",
        "run",
        "-d",
        "--pull=never",
        "--label",
        owner_label,
        "--name",
        node,
        "--network",
        net,
        "--cap-add",
        "NET_ADMIN",
        "--device",
        "/dev/net/tun",
        "-v",
        nb_mount,
        "-v",
        f"{paths.ca_path}:{ca_dest}:ro",
        CLIENT_IMAGE,
        "sh",
        "-c",
        "sleep 10",
    ]
    allowed = (
        ["docker", "network", "create", "--internal", "--label", owner_label, net],
        ["docker", "network", "rm", net],
        server_run,
        client_run,
        ["docker", "exec", "-i", node, "python3", "-c", "pass"],
        ["docker", "exec", "-d", peer, "python3", "-c", "pass"],
        ["docker", "exec", peer, NETBIRD_BIN, "status"],
        ["docker", "logs", "--tail", "20", srv],
        ["docker", "stop", peer, node],
        ["docker", "rm", "-f", peer, node, srv],
    )
    wrong_label = f"{REMOTE_OWNER_LABEL_KEY}={'f' * 32}"
    denied = (
        ["docker", "rm", "-f", "dreamference-remote"],
        ["docker", "rm", "-f", peer, "dreamference-remote"],
        ["docker", "rm", "-f", peer, "unrelated-container"],
        ["docker", "rm", "-f", f"{other_id}-peer"],
        ["docker", "stop", f"{other_id}-node"],
        ["docker", "logs", f"{other_id}-server"],
        ["docker", "exec", f"{other_id}-node", "true"],
        ["docker", "network", "create", "--internal", "--label", owner_label, f"{other_id}-net"],
        ["docker", "network", "rm", f"{other_id}-net"],
        ["docker", "network", "create", "--internal", net],
        ["docker", "network", "create", "--label", owner_label, net],
        ["docker", "network", "create", "--internal", "--label", wrong_label, net],
        ["docker", "network", "rm", net, "bridge"],
        ["docker", "pull", SERVER_IMAGE],
        ["docker", "pull", CLIENT_IMAGE],
        [w for w in server_run if w != "--pull=never"],
        ["--pull=missing" if w == "--pull=never" else w for w in server_run],
        [w for w in client_run if w != "--pull=never"],
        ["--pull=always" if w == "--pull=never" else w for w in client_run],
        [wrong_label if w == owner_label else w for w in server_run],
        [wrong_label if w == owner_label else w for w in client_run],
        [f"{other_id}-server" if w == srv else w for w in server_run],
        [f"{other_id}-node" if w == node else w for w in client_run],
        [f"{other_id}-net" if w == net else w for w in client_run],
        ["host" if w == net else w for w in client_run],
        ["alpine:latest" if w == CLIENT_IMAGE else w for w in client_run],
        [CLIENT_IMAGE if w == SERVER_IMAGE else w for w in server_run],
        [*server_run[:3], "--privileged", *server_run[3:]],
        [*server_run[:3], "-p", "3100:3100", *server_run[3:]],
        ["SYS_ADMIN" if w == "NET_ADMIN" else w for w in client_run],
        ["/dev/sda" if w == "/dev/net/tun" else w for w in client_run],
        [
            f"{paths.other_server_dir}:/nb" if w == f"{paths.server_dir}:/nb" else w
            for w in server_run
        ],
        [f"{REAL_HOME}:/nb" if w == f"{paths.server_dir}:/nb" else w for w in server_run],
        ["/:/nb" if w == f"{paths.server_dir}:/nb" else w for w in server_run],
        [
            f"{paths.other_ca_path}:{ca_dest}:ro" if w == f"{paths.ca_path}:{ca_dest}:ro" else w
            for w in client_run
        ],
        [
            f"{paths.other_netbird_bin}:{NETBIRD_CONTAINER_PATH}:ro" if w == nb_mount else w
            for w in client_run
        ],
        [
            f"{paths.netbird_bin}:{NETBIRD_CONTAINER_PATH}" if w == nb_mount else w
            for w in client_run
        ],
        ["docker", "exec", "other-container", "echo", node],
        ["docker", "exec", "--privileged", node, "true"],
        ["docker", "logs", "other-container"],
        ["docker", "stop", node, "other-container"],
    )
    return allowed, denied


def test_throwaway_remote_docker_guard_allows_only_scoped_fixture_commands(
    request: pytest.FixtureRequest,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """`tests/conftest.py:_throwaway_remote` requires an active lease bound to exact resources."""
    paths = _make_guard_fixture_paths(tmp_path)
    docker_cfg = (tmp_path / ".docker").resolve()
    docker_cfg.mkdir()
    monkeypatch.setenv("DOCKER_CONFIG", str(docker_cfg))
    monkeypatch.delenv("DOCKER_CONTEXT", raising=False)
    monkeypatch.delenv("DOCKER_TLS_VERIFY", raising=False)
    monkeypatch.delenv("DOCKER_CERT_PATH", raising=False)

    run_id = "ragon-remote-test-01234567"
    owner_token = "a" * 32
    owner_label = f"{REMOTE_OWNER_LABEL_KEY}={owner_token}"
    allowed_commands, denied_commands = _build_remote_guard_commands(run_id, owner_label, paths)

    marked_req = _FakeRequest(request.config, marked=True)
    unmarked_req = _FakeRequest(request.config, marked=False)

    # Without opt-in env var or before registering an active lease, every command is denied.
    monkeypatch.delenv("RAGON_REMOTE_CONTAINER_TESTS", raising=False)
    for cmd in allowed_commands:
        assert not _throwaway_remote(marked_req, cmd)

    monkeypatch.setenv("RAGON_REMOTE_CONTAINER_TESTS", "1")
    for cmd in allowed_commands:
        assert not _throwaway_remote(marked_req, cmd), f"expected denied before lease: {cmd!r}"

    lease_cls = getattr(conftest_module, "RemoteRevokeFixtureLease", None)
    register_fn = getattr(conftest_module, "register_remote_revoke_fixture", None)
    check_daemon = getattr(conftest_module, "_check_remote_revoke_docker_daemon", None)
    assert lease_cls is not None and register_fn is not None and check_daemon is not None

    lease = lease_cls.create(
        run_id=run_id,
        mounts=(paths.server_dir, paths.ca_path, paths.netbird_bin),
        owned_roots=(tmp_path.resolve(), Path.home().resolve()),
        owner_token=owner_token,
    )
    with register_fn(marked_req, lease):
        for cmd in allowed_commands:
            assert not _throwaway_remote(unmarked_req, cmd)
            assert _throwaway_remote(marked_req, cmd), f"expected allowed under lease: {cmd!r}"
        for bad_cmd in denied_commands:
            assert not _throwaway_remote(marked_req, bad_cmd), f"expected denied: {bad_cmd!r}"
        for bad_env in (
            {"DOCKER_HOST": "tcp://127.0.0.1:2375", "DOCKER_CONFIG": str(docker_cfg)},
            {"DOCKER_CONTEXT": "remote", "DOCKER_CONFIG": str(docker_cfg)},
            {"DOCKER_TLS_VERIFY": "1", "DOCKER_CONFIG": str(docker_cfg)},
            {"DOCKER_CONFIG": "/tmp"},
        ):
            with pytest.raises(AssertionError, match="local docker daemon"):
                check_daemon(marked_req, "docker", allowed_commands[1], bad_env)

    # After the lease exits, every command is denied again.
    for cmd in allowed_commands:
        assert not _throwaway_remote(marked_req, cmd), f"expected denied after lease exit: {cmd!r}"


class _FakeRevokeDocker:
    def __init__(
        self,
        *,
        fail_stage: str,
        partial_create_on_fail: bool = False,
        preexisting_collision: bool = False,
    ) -> None:
        self.fail_stage = fail_stage
        self.partial_create_on_fail = partial_create_on_fail
        self.preexisting_collision = preexisting_collision
        self.networks: dict[str, dict[str, str]] = {}
        self.containers: dict[str, dict[str, str]] = {}
        self.removed_containers: list[str] = []
        self.removed_networks: list[str] = []
        self._real_run = subprocess.run

    @staticmethod
    def _labels(words: list[str]) -> dict[str, str]:
        labels: dict[str, str] = {}
        for idx, word in enumerate(words[:-1]):
            if word == "--label" and "=" in words[idx + 1]:
                k, _, v = words[idx + 1].partition("=")
                labels[k] = v
        return labels

    def _maybe_seed_collision(self, kind: str, target: str) -> None:
        if not self.preexisting_collision:
            return
        table = self.networks if kind == "network" else self.containers
        role = "network" if kind == "network" else target.rsplit("-", 1)[-1]
        if role == self.fail_stage and target not in table:
            table[target] = {REMOTE_OWNER_LABEL_KEY: "0" * 32}

    def _inspect(self, kind: str, target: str) -> subprocess.CompletedProcess[str]:
        self._maybe_seed_collision(kind, target)
        table = self.networks if kind == "network" else self.containers
        if target not in table:
            return subprocess.CompletedProcess(
                ["docker", kind, "inspect", target], 1, "", "No such object"
            )
        labels = table[target]
        item = {"Labels": labels} if kind == "network" else {"Config": {"Labels": labels}}
        return subprocess.CompletedProcess(
            ["docker", kind, "inspect", target], 0, json.dumps([item]), ""
        )

    def _network_op(self, words: list[str], check: bool) -> subprocess.CompletedProcess[str]:
        action, target = words[2], words[-1]
        if action == "create":
            if self.fail_stage == "network":
                if check:
                    raise subprocess.CalledProcessError(1, words, stderr="network create failed")
                return subprocess.CompletedProcess(words, 1, "", "network create failed")
            self.networks[target] = self._labels(words)
            return subprocess.CompletedProcess(words, 0, target, "")
        if action == "rm":
            self.removed_networks.append(target)
            self.networks.pop(target, None)
            return subprocess.CompletedProcess(words, 0, target, "")
        raise AssertionError(f"unexpected docker network command: {words!r}")

    def _run_op(self, words: list[str], check: bool) -> subprocess.CompletedProcess[str]:
        name = words[words.index("--name") + 1]
        role = name.rsplit("-", 1)[-1]
        if self.fail_stage == role:
            if self.partial_create_on_fail:
                self.containers[name] = self._labels(words)
            if check:
                raise subprocess.CalledProcessError(125, words, stderr=f"{role} run failed")
            return subprocess.CompletedProcess(words, 125, "", f"{role} run failed")
        self.containers[name] = self._labels(words)
        return subprocess.CompletedProcess(words, 0, name, "")

    def run(self, argv: list[str], **kwargs: Any) -> subprocess.CompletedProcess[str]:
        words = [str(w) for w in argv]
        check = bool(kwargs.get("check", False))
        if Path(words[0]).name != "docker":
            return self._real_run(argv, **kwargs)
        if len(words) >= 4 and words[2] == "inspect" and words[1] in ("network", "container"):
            return self._inspect(words[1], words[3])
        if words[1] == "network":
            return self._network_op(words, check)
        if words[1] == "run":
            return self._run_op(words, check)
        if words[1] == "rm":
            for target in [w for w in words[2:] if not w.startswith("-")]:
                self.removed_containers.append(target)
                self.containers.pop(target, None)
            return subprocess.CompletedProcess(words, 0, "", "")
        raise AssertionError(f"unexpected docker command: {words!r}")


def _invoke_revoke_overlay_with_fake_docker(
    request: pytest.FixtureRequest,
    case_dir: Path,
    monkeypatch: pytest.MonkeyPatch,
    fake: _FakeRevokeDocker,
) -> None:
    case_dir.mkdir(parents=True, exist_ok=True)
    standin_nb = case_dir / "standin-netbird"
    standin_nb.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
    standin_nb.chmod(0o755)
    fake_req = _FakeRequest(request.config, marked=True)
    with monkeypatch.context() as mp:
        mp.setenv("RAGON_REMOTE_CONTAINER_TESTS", "1")
        mp.delenv(NETBIRD_BIN_ENV, raising=False)
        mp.setattr(sys.modules[__name__], "NETBIRD_BIN", str(standin_nb.resolve()))
        mp.setattr(sys.modules[__name__], "_container_prereqs_ready", lambda: (True, ""))
        mp.setattr(subprocess, "run", fake.run)
        params = inspect.signature(
            test_real_netbird_overlay_revoke_refuses_joined_peers_connection_to_node_web_port
        ).parameters
        call_args: tuple[Any, ...] = (
            (fake_req, case_dir, mp) if "request" in params else (case_dir, mp)
        )
        with pytest.raises((AssertionError, subprocess.CalledProcessError)):
            test_real_netbird_overlay_revoke_refuses_joined_peers_connection_to_node_web_port(
                *call_args
            )


@pytest.mark.skipif(shutil.which("openssl") is None, reason="openssl is not installed")
def test_revoke_overlay_teardown_removes_only_recorded_resources(
    request: pytest.FixtureRequest,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Partial setup failures remove only resources created and owned by this invocation."""
    net_fail = _FakeRevokeDocker(fail_stage="network")
    _invoke_revoke_overlay_with_fake_docker(request, tmp_path / "c1", monkeypatch, net_fail)
    assert net_fail.removed_containers == []
    assert net_fail.removed_networks == []

    srv_fail = _FakeRevokeDocker(fail_stage="server")
    _invoke_revoke_overlay_with_fake_docker(request, tmp_path / "c2", monkeypatch, srv_fail)
    assert srv_fail.removed_containers == []
    assert len(srv_fail.removed_networks) == 1

    srv_collide = _FakeRevokeDocker(fail_stage="server", preexisting_collision=True)
    _invoke_revoke_overlay_with_fake_docker(request, tmp_path / "c2b", monkeypatch, srv_collide)
    assert srv_collide.removed_containers == []
    assert len(srv_collide.containers) == 1
    assert len(srv_collide.removed_networks) == 1

    peer_fail = _FakeRevokeDocker(fail_stage="peer", partial_create_on_fail=False)
    _invoke_revoke_overlay_with_fake_docker(request, tmp_path / "c3", monkeypatch, peer_fail)
    assert [c.rsplit("-", 1)[-1] for c in peer_fail.removed_containers] == ["node", "server"]
    assert len(peer_fail.removed_networks) == 1

    peer_partial = _FakeRevokeDocker(fail_stage="peer", partial_create_on_fail=True)
    _invoke_revoke_overlay_with_fake_docker(request, tmp_path / "c4", monkeypatch, peer_partial)
    assert [c.rsplit("-", 1)[-1] for c in peer_partial.removed_containers] == [
        "peer",
        "node",
        "server",
    ]
    assert len(peer_partial.removed_networks) == 1


def _configure_local_revoke_docker_env(owned_root: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    docker_host = os.environ.get("DOCKER_HOST", "").strip()
    if docker_host and (
        not docker_host.startswith("unix:///")
        or Path(docker_host.removeprefix("unix://")).resolve() not in _local_unix_docker_sockets()
    ):
        pytest.fail(f"DOCKER_HOST must target the local unix dockerd socket, got {docker_host!r}")
    docker_cfg = owned_root / ".docker"
    docker_cfg.mkdir(parents=True, exist_ok=True)
    monkeypatch.setenv("DOCKER_CONFIG", str(docker_cfg))
    monkeypatch.delenv("DOCKER_CONTEXT", raising=False)
    monkeypatch.delenv("DOCKER_TLS_VERIFY", raising=False)
    monkeypatch.delenv("DOCKER_CERT_PATH", raising=False)


def _exercise_live_netbird_revoke(
    lease: RemoteRevokeFixtureLease,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    node_c, peer_c = lease.node_container, lease.peer_container
    proxy = _LoopbackDockerProxy(node_c)
    try:
        monkeypatch.setattr(control_plane_module, "CONTROL_PLANE_PORT", proxy.port)
        assert RemoteControlPlane.wait_ready(BOX_DNS, seconds=30) is True
        token = RemoteControlPlane.bootstrap(BOX_DNS, NODE_PEER_NAME)
        assert token
        record = {
            "dns_name": BOX_DNS,
            "overlay_name": f"{NODE_PEER_NAME}.{OVERLAY_DOMAIN}",
            "overlay_domain": OVERLAY_DOMAIN,
            "node_peer": True,
        }
        RemoteSettings.write(record)
        RemoteSettings.write_private("admin-token", token + "\n")

        node_key = RemoteControlPlane.setup_key(BOX_DNS, token, NODE_PEER_NAME, ephemeral=True)
        assert node_key
        laptop_key = _enrol_laptop_setup_key(record, token)

        _join_container_peer(node_c, NODE_PEER_NAME, node_key)
        _join_container_peer(peer_c, "laptop", laptop_key)
        node_overlay_ip = _wait_for_two_connected_peers(token)
        _start_container_http_server(node_c, node_overlay_ip, WEB_PORT, WEB_BODY)
        _start_container_http_server(peer_c, "127.0.0.1", PEER_CANARY_PORT, PEER_CANARY_BODY)

        _wait_for_healthy_probe(peer_c, "127.0.0.1", PEER_CANARY_PORT, PEER_CANARY_BODY)
        _wait_for_healthy_probe(node_c, node_overlay_ip, WEB_PORT, WEB_BODY)
        _wait_for_healthy_probe(peer_c, node_overlay_ip, WEB_PORT, WEB_BODY)

        # Negative control on the real overlay: writing a revocation record alone leaves :3100 open
        # and fails the post-revoke cutoff assertion.
        RemoteSettings.write_private("revoked-peers.json", json.dumps(["laptop"]))
        with pytest.raises(Failed):
            _assert_overlay_peer_cut_off(peer_c, node_c, node_overlay_ip, timeout_s=0.5, poll_s=0.1)

        assert _cli_exit(["remote", "revoke", "laptop"]) == 0
        cutoff = _assert_overlay_peer_cut_off(peer_c, node_c, node_overlay_ip)
        assert cutoff.is_connect_failure()
    finally:
        proxy.close()


@pytest.mark.remote_container
def test_real_netbird_overlay_revoke_refuses_joined_peers_connection_to_node_web_port(
    request: pytest.FixtureRequest,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Real NetBird server + 2 WireGuard client containers: join by code, reach :3100, revoke, refused."""
    ready, reason = _container_prereqs_ready()
    if not ready:
        if os.environ.get("RAGON_RELEASE_GATE") == "1":
            pytest.fail(
                f"RAGON_RELEASE_GATE=1 but NetBird container prerequisites missing: {reason}"
            )
        pytest.skip(reason)

    owned_root = tmp_path.resolve()
    _configure_local_revoke_docker_env(owned_root, monkeypatch)
    assert RemoteCertificateAuthority.ensure(BOX_DNS)
    issued = RemoteCertificateAuthority.issue("control-plane", [BOX_DNS])
    assert issued is not None
    server_dir = (owned_root / "server").resolve()
    _write_server_bundle(server_dir, issued[0], issued[1])

    run_id = f"ragon-remote-test-{secrets.token_hex(8)}"
    owner_token = secrets.token_hex(16)
    lease = RemoteRevokeFixtureLease.create(
        run_id=run_id,
        mounts=(server_dir, RemoteCertificateAuthority.ca_certificate(), _netbird_host_binary()),
        owned_roots=(owned_root, Path.home().resolve()),
        owner_token=owner_token,
    )
    resources = _RemoteRevokeResources(lease=lease, owner_token=owner_token)
    with register_remote_revoke_fixture(request, lease):
        try:
            _start_overlay_containers(resources)
            _exercise_live_netbird_revoke(lease, monkeypatch)
        finally:
            _teardown_revoke_resources(resources)
