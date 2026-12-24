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
import io
import json
import os
import secrets
import shutil
import socket
import sqlite3
import ssl
import subprocess
import threading
import time
import urllib.error
import urllib.request
from collections.abc import Callable
from dataclasses import dataclass
from email.message import Message
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from typing import Any, Final

import pytest
from _pytest.outcomes import Failed
from conftest import REAL_HOME, REMOTE_CONTAINER_MARK, _throwaway_remote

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
    if not Path(NETBIRD_BIN).is_file() or not Path("/dev/net/tun").exists():
        return False, f"{NETBIRD_BIN} and /dev/net/tun are required"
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


def _start_overlay_containers(
    network: str,
    server_c: str,
    client_containers: tuple[str, str],
    server_dir: Path,
    ca_path: Path,
) -> None:
    subprocess.run(
        ["docker", "network", "create", "--internal", network],
        check=True,
        capture_output=True,
        text=True,
    )
    subprocess.run(
        [
            "docker",
            "run",
            "-d",
            "--pull=never",
            "--name",
            server_c,
            "--network",
            network,
            "--network-alias",
            BOX_DNS,
            "-e",
            "NB_SETUP_PAT_ENABLED=true",
            "-v",
            f"{server_dir}:/nb",
            SERVER_IMAGE,
            "--config",
            "/nb/config.yaml",
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    for container_name in client_containers:
        subprocess.run(
            [
                "docker",
                "run",
                "-d",
                "--pull=never",
                "--name",
                container_name,
                "--network",
                network,
                "--cap-add",
                "NET_ADMIN",
                "--device",
                "/dev/net/tun",
                "-v",
                f"{NETBIRD_BIN}:{NETBIRD_BIN}:ro",
                "-v",
                f"{ca_path}:/usr/local/share/ca-certificates/ragon-node-ca.crt:ro",
                CLIENT_IMAGE,
                "sh",
                "-c",
                "update-ca-certificates >/dev/null 2>&1 && "
                "mkdir -p /var/lib/netbird /var/log/netbird /var/run && "
                f"{NETBIRD_BIN} service run --log-file /var/log/netbird/client.log & "
                "exec sleep 600",
            ],
            check=True,
            capture_output=True,
            text=True,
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


def test_throwaway_remote_docker_guard_allows_only_scoped_fixture_commands(
    request: pytest.FixtureRequest,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Pure argument tests for `tests/conftest.py:_throwaway_remote` allow/deny rules."""
    server_dir = tmp_path / "server"
    server_dir.mkdir()
    ca_path = tmp_path / "ca.crt"
    ca_path.write_text("cert", encoding="utf-8")

    net = "ragon-remote-test-42-net"
    srv = "ragon-remote-test-42-server"
    node = "ragon-remote-test-42-node"
    peer = "ragon-remote-test-42-peer"
    ca_dest = "/usr/local/share/ca-certificates/ragon-node-ca.crt"

    server_run = [
        "docker",
        "run",
        "-d",
        "--pull=never",
        "--name",
        srv,
        "--network",
        net,
        "--network-alias",
        BOX_DNS,
        "-e",
        "NB_SETUP_PAT_ENABLED=true",
        "-v",
        f"{server_dir}:/nb",
        SERVER_IMAGE,
        "--config",
        "/nb/config.yaml",
    ]
    client_run = [
        "docker",
        "run",
        "-d",
        "--pull=never",
        "--name",
        node,
        "--network",
        net,
        "--cap-add",
        "NET_ADMIN",
        "--device",
        "/dev/net/tun",
        "-v",
        f"{NETBIRD_BIN}:{NETBIRD_BIN}:ro",
        "-v",
        f"{ca_path}:{ca_dest}:ro",
        CLIENT_IMAGE,
        "sh",
        "-c",
        "sleep 10",
    ]
    allowed_commands = (
        ["docker", "network", "create", "--internal", net],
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

    marked_req = _FakeRequest(request.config, marked=True)
    unmarked_req = _FakeRequest(request.config, marked=False)

    # Without opt-in env var, even marked tests are denied.
    monkeypatch.delenv("RAGON_REMOTE_CONTAINER_TESTS", raising=False)
    for cmd in allowed_commands:
        assert not _throwaway_remote(marked_req, cmd)

    # With opt-in env var set, unmarked tests are still denied, and marked fixture commands pass.
    monkeypatch.setenv("RAGON_REMOTE_CONTAINER_TESTS", "1")
    for cmd in allowed_commands:
        assert not _throwaway_remote(unmarked_req, cmd)
        assert _throwaway_remote(marked_req, cmd), f"expected allowed: {cmd!r}"

    denied_commands = (
        # Touching production container or pulling images.
        ["docker", "rm", "-f", "dreamference-remote"],
        ["docker", "rm", "-f", peer, "dreamference-remote"],
        ["docker", "rm", "-f", peer, "unrelated-container"],
        ["docker", "pull", SERVER_IMAGE],
        ["docker", "pull", CLIENT_IMAGE],
        # Missing or permissive --pull on either image launch.
        [w for w in server_run if w != "--pull=never"],
        ["--pull=missing" if w == "--pull=never" else w for w in server_run],
        [w for w in client_run if w != "--pull=never"],
        ["--pull=always" if w == "--pull=never" else w for w in client_run],
        # Network creation without --internal, non-fixture network, or multi-network rm with real net.
        ["docker", "network", "create", net],
        ["docker", "network", "create", "--internal", "bridge-net"],
        ["docker", "network", "create", "--internal", net, "ragon-remote-test-42-extra-net"],
        ["docker", "network", "rm", net, "bridge"],
        # Prefix smuggled in trailing args while targeting another container.
        ["docker", "exec", "other-container", "echo", node],
        ["docker", "exec", "--privileged", node, "true"],
        ["docker", "logs", "other-container"],
        ["docker", "stop", node, "other-container"],
        # Unsafe run options: host network, wrong network prefix, unpinned image, port publish, host paths.
        ["host" if w == net else w for w in client_run],
        ["ragon-remote-test-99-net" if w == net else w for w in client_run],
        ["alpine:latest" if w == CLIENT_IMAGE else w for w in client_run],
        [CLIENT_IMAGE if w == SERVER_IMAGE else w for w in server_run],
        [*server_run[:3], "--privileged", *server_run[3:]],
        [*server_run[:3], "-p", "3100:3100", *server_run[3:]],
        ["SYS_ADMIN" if w == "NET_ADMIN" else w for w in client_run],
        ["/dev/sda" if w == "/dev/net/tun" else w for w in client_run],
        [f"{REAL_HOME}:/nb" if w == f"{server_dir}:/nb" else w for w in server_run],
        ["/:/nb" if w == f"{server_dir}:/nb" else w for w in server_run],
        [
            f"{NETBIRD_BIN}:{NETBIRD_BIN}" if w == f"{NETBIRD_BIN}:{NETBIRD_BIN}:ro" else w
            for w in client_run
        ],
    )
    for bad_cmd in denied_commands:
        assert not _throwaway_remote(marked_req, bad_cmd), f"expected denied: {bad_cmd!r}"


@pytest.mark.remote_container
def test_real_netbird_overlay_revoke_refuses_joined_peers_connection_to_node_web_port(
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

    # A random suffix per run: teardown removes these names, so no other run may share them.
    prefix = f"ragon-remote-test-{os.getpid()}x{secrets.token_hex(4)}"
    network, server_c, node_c, peer_c = (
        f"{prefix}-net",
        f"{prefix}-server",
        f"{prefix}-node",
        f"{prefix}-peer",
    )

    assert RemoteCertificateAuthority.ensure(BOX_DNS)
    issued = RemoteCertificateAuthority.issue("control-plane", [BOX_DNS])
    assert issued is not None
    server_dir = tmp_path / "server"
    _write_server_bundle(server_dir, issued[0], issued[1])

    proxy: _LoopbackDockerProxy | None = None
    try:
        _start_overlay_containers(
            network,
            server_c,
            (node_c, peer_c),
            server_dir,
            RemoteCertificateAuthority.ca_certificate(),
        )
        proxy = _LoopbackDockerProxy(node_c)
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
            _assert_overlay_peer_cut_off(
                peer_c,
                node_c,
                node_overlay_ip,
                timeout_s=0.5,
                poll_s=0.1,
            )

        assert _cli_exit(["remote", "revoke", "laptop"]) == 0
        cutoff = _assert_overlay_peer_cut_off(peer_c, node_c, node_overlay_ip)
        assert cutoff.is_connect_failure()
    finally:
        if proxy is not None:
            proxy.close()
        for container_name in (peer_c, node_c, server_c):
            subprocess.run(["docker", "rm", "-f", container_name], capture_output=True, check=False)
        subprocess.run(["docker", "network", "rm", network], capture_output=True, check=False)
        subprocess.run(["chmod", "-R", "u+rwX", str(server_dir)], capture_output=True, check=False)
