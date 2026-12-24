"""The control plane's seams and refusals (specs/DREAMFERENCE_RAGON_REMOTE_ACCESS.md §2).

The node's folder is the test's own HOME. The management client and CLI also run against
a disposable loopback TLS fixture. No test reaches Docker or systemd.
"""

import contextlib
import http.client
import json
import secrets
import shutil
import socket
import ssl
import stat
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

import pytest

import dreamference.remote.remote_control_plane as control_plane_module
from dreamference.config import container_restart
from dreamference.remote import RemoteControlPlane, RemoteSettings
from dreamference.remote.remote_box import RemoteBox
from dreamference.remote.remote_certificate_authority import RemoteCertificateAuthority
from dreamference.remote.remote_tunnel import RemoteTunnel

BOX = "remote.example.org"
NODE_ID = "7c1e0c7a-58a4-4b0c-9a7e-0d7a54f6b001"


def _done(argv, out="", code=0, err=""):
    return subprocess.CompletedProcess(argv, code, out, err)


class _Answer:
    def __init__(self, status, raw):
        self.status = status
        self._raw = raw

    def read(self):
        return self._raw


def _connection(monkeypatch, status=200, raw=b"{}", fail=None, seen=None):
    """Replaces the HTTPS connection with one that answers `raw`, or raises `fail`."""

    class Fake:
        def __init__(self, port, server_name, context, timeout):
            if seen is not None:
                seen.update(port=port, server_name=server_name, timeout=timeout, context=context)
            self.closed = False

        def request(self, method, path, body=None, headers=None):
            if seen is not None:
                seen.update(method=method, path=path, body=body, headers=headers)
            if fail is not None:
                raise fail

        def getresponse(self):
            return _Answer(status, raw)

        def close(self):
            if seen is not None:
                seen["closed"] = True

    monkeypatch.setattr(RemoteControlPlane, "_Connection", Fake)


def _api(monkeypatch, replies):
    """Replaces `_request` with a scripted one; returns the calls it saw."""
    calls = []

    def fake(cls, dns_name, method, path, body=None, token=None):
        calls.append((method, path, body, token))
        return replies(method, path) if callable(replies) else replies

    monkeypatch.setattr(RemoteControlPlane, "_request", classmethod(fake))
    return calls


# -- the seams


def test_a_missing_docker_or_a_timeout_is_a_failed_command_not_a_raise(monkeypatch):
    def missing(argv, **kwargs):
        raise FileNotFoundError("docker")

    monkeypatch.setattr(subprocess, "run", missing)
    result = RemoteControlPlane._run(["docker", "ps"])
    assert result.returncode == 127 and "docker" in result.stderr

    def slow(argv, **kwargs):
        raise subprocess.TimeoutExpired(argv, 1)

    monkeypatch.setattr(subprocess, "run", slow)
    assert RemoteControlPlane._run(["docker", "ps"]).returncode == 127


def test_the_connection_checks_the_certificate_against_the_boxs_name_not_loopback(monkeypatch):
    seen = {}

    class Context:
        def wrap_socket(self, raw, server_hostname=None):
            seen["hostname"] = server_hostname
            return "wrapped"

    monkeypatch.setattr(
        "dreamference.remote.remote_control_plane.socket.create_connection",
        lambda address, timeout: seen.update(address=address) or "raw",
    )
    connection = RemoteControlPlane._Connection(33443, BOX, Context(), timeout=5)
    connection.connect()
    assert seen["address"] == ("127.0.0.1", 33443)
    assert seen["hostname"] == BOX
    assert connection.sock == "wrapped"


def test_a_request_is_json_with_the_token_and_the_connection_is_closed(monkeypatch):
    seen = {}
    _connection(monkeypatch, 200, b'{"ok": true}', seen=seen)
    status, body = RemoteControlPlane._request(BOX, "POST", "/api/x", {"a": 1}, token="tok")
    assert (status, body) == (200, {"ok": True})
    assert seen["server_name"] == BOX and seen["port"] == 33443
    assert seen["headers"]["Authorization"] == "Token tok"
    assert json.loads(seen["body"]) == {"a": 1}
    assert seen["closed"]


def test_a_request_without_a_token_sends_no_authorization(monkeypatch):
    seen = {}
    _connection(monkeypatch, 200, b"", seen=seen)
    assert RemoteControlPlane._request(BOX, "GET", "/api/instance") == (200, {})
    assert "Authorization" not in seen["headers"] and seen["body"] is None


def test_a_request_checks_the_node_ca_against_the_boxs_certificate(monkeypatch):
    ca = RemoteCertificateAuthority.ca_certificate()
    ca.parent.mkdir(parents=True, exist_ok=True)
    ca.write_text("the node's certificate authority", encoding="utf-8")
    seen = {}

    class Context:
        def __init__(self):
            self.cafile = None

        def load_verify_locations(self, cafile=None, capath=None, cadata=None):
            self.cafile = cafile

    monkeypatch.setattr(
        "dreamference.remote.remote_control_plane.ssl.create_default_context",
        lambda: Context(),
    )
    _connection(monkeypatch, 200, b"{}", seen=seen)
    status, body = RemoteControlPlane._request(BOX, "GET", "/api/instance")
    assert (status, body) == (200, {})
    assert seen["context"].cafile == str(ca), "the node's CA backs the certificate check"
    assert seen["closed"]


@pytest.mark.parametrize(
    "fail",
    [
        ConnectionRefusedError("refused"),
        ssl.SSLError("bad certificate"),
        http.client.BadStatusLine("x"),
    ],
)
def test_an_unreachable_or_untrusted_management_is_status_zero_not_a_raise(monkeypatch, fail):
    seen = {}
    _connection(monkeypatch, fail=fail, seen=seen)
    status, body = RemoteControlPlane._request(BOX, "GET", "/api/instance")
    assert status == 0 and "error" in body
    assert seen["closed"], "the connection is closed after a failure too"


def test_a_reply_that_is_not_json_is_kept_as_a_short_error_text(monkeypatch):
    _connection(monkeypatch, 502, b"<html>" + b"x" * 1000 + b"\xff")
    status, body = RemoteControlPlane._request(BOX, "GET", "/api/instance")
    assert status == 502 and body["error"].startswith("<html>") and len(body["error"]) <= 300


# -- the container


def _commands(monkeypatch, fails=(), stderr=""):
    """Replaces `_run`; a command whose argv contains one of `fails`' words fails."""
    calls = []

    def fake(cls, argv, timeout=300):
        calls.append(argv)
        bad = any(all(word in argv for word in failing.split()) for failing in fails)
        return _done(argv, code=1 if bad else 0, err=stderr if bad else "")

    monkeypatch.setattr(RemoteControlPlane, "_run", classmethod(fake))
    return calls


def test_a_start_stops_when_the_internal_network_cannot_be_made(monkeypatch):
    calls = _commands(monkeypatch, fails=("network inspect", "network create"), stderr="boom")
    assert RemoteControlPlane.start() is False
    assert not any(argv[:2] == ["docker", "run"] for argv in calls), (
        "no container without its network"
    )


def test_a_start_stops_when_docker_run_fails(monkeypatch):
    monkeypatch.setattr(RemoteControlPlane, "geolocation_ready", classmethod(lambda cls: True))
    monkeypatch.setattr(
        RemoteControlPlane, "install_proxy", classmethod(lambda cls: pytest.fail("proxy"))
    )
    _commands(monkeypatch, fails=("run",), stderr="no image")
    assert RemoteControlPlane.start() is False


def test_a_start_without_the_loopback_proxy_is_a_failed_start(monkeypatch):
    monkeypatch.setattr(RemoteControlPlane, "geolocation_ready", classmethod(lambda cls: True))
    monkeypatch.setattr(RemoteControlPlane, "install_proxy", classmethod(lambda cls: False))
    _commands(monkeypatch)
    assert RemoteControlPlane.start() is False


def test_a_start_that_cannot_fetch_the_geolocation_databases_starts_nothing(monkeypatch):
    monkeypatch.setattr(RemoteControlPlane, "geolocation_ready", classmethod(lambda cls: False))
    monkeypatch.setattr(RemoteControlPlane, "prime_geolocation", classmethod(lambda cls: False))
    calls = _commands(monkeypatch)
    assert RemoteControlPlane.start() is False
    assert not any(argv[:2] == ["docker", "run"] for argv in calls)


def test_a_restart_that_docker_refuses_is_false(monkeypatch):
    _commands(monkeypatch, fails=("restart",), stderr="no such container")
    assert RemoteControlPlane.restart() is False


@pytest.mark.parametrize("recorded", [False, True])
def test_the_geolocation_fetch_runs_on_the_default_bridge_without_a_setup_token(
    monkeypatch, tmp_path, recorded
):
    if recorded:  # update rollback is set up (#1566)
        (tmp_path / "record.json").touch()
    monkeypatch.setattr(container_restart, "STATE", tmp_path)
    calls = _commands(monkeypatch)
    ready = iter([False, True, True])
    monkeypatch.setattr(
        RemoteControlPlane, "geolocation_ready", classmethod(lambda cls: next(ready))
    )
    monkeypatch.setattr("dreamference.remote.remote_control_plane.time.sleep", lambda s: None)
    assert RemoteControlPlane.prime_geolocation(seconds=5) is True
    run = next(argv for argv in calls if argv[:2] == ["docker", "run"])
    assert run[run.index("--network") + 1] == "bridge"
    assert "--ip" not in run and "-p" not in run and "NB_SETUP_PAT_ENABLED=true" not in run
    assert run[run.index("--restart") + 1] == "no"
    assert not any("ragon.restart" in word for word in run), "nobody starts this one again"
    assert calls[-1][:3] == ["docker", "rm", "-f"], "the container is removed once the files are in"


def test_a_geolocation_fetch_that_cannot_start_or_never_finishes_is_false(monkeypatch):
    _commands(monkeypatch, fails=("run",))
    assert RemoteControlPlane.prime_geolocation(seconds=0) is False
    calls = _commands(monkeypatch)
    monkeypatch.setattr(RemoteControlPlane, "geolocation_ready", classmethod(lambda cls: False))
    assert RemoteControlPlane.prime_geolocation(seconds=0) is False
    assert calls[-1][:3] == ["docker", "rm", "-f"], (
        "the container is removed even when nothing arrived"
    )


def test_the_proxy_install_is_false_when_any_systemctl_step_fails(monkeypatch):
    calls = _commands(monkeypatch, fails=("enable",))
    assert RemoteControlPlane.install_proxy() is False
    assert len(calls) == 3
    for name in RemoteControlPlane.proxy_units():
        assert (RemoteControlPlane.unit_dir() / name).is_file()


def test_removing_the_proxy_deletes_its_units_and_the_network(monkeypatch):
    _commands(monkeypatch)
    RemoteControlPlane.install_proxy()
    calls = _commands(monkeypatch)
    RemoteControlPlane.remove_proxy()
    for name in RemoteControlPlane.proxy_units():
        assert not (RemoteControlPlane.unit_dir() / name).exists()
    assert calls[-1][:3] == ["docker", "network", "rm"]
    RemoteControlPlane.remove_proxy()  # idempotent: no units, no raise


def test_stopping_an_absent_container_counts_as_stopped_but_another_error_does_not(monkeypatch):
    _commands(monkeypatch, fails=("rm",), stderr="Error: No such container: dreamference-remote")
    assert RemoteControlPlane.stop() is True
    _commands(monkeypatch, fails=("rm",), stderr="permission denied")
    assert RemoteControlPlane.stop() is False


def test_waiting_for_management_gives_none_after_the_deadline_and_reads_setup_required(monkeypatch):
    monkeypatch.setattr("dreamference.remote.remote_control_plane.time.sleep", lambda s: None)
    _api(monkeypatch, (0, {"error": "refused"}))
    assert RemoteControlPlane.wait_ready(BOX, seconds=0) is None
    _api(monkeypatch, (200, {"setup_required": True}))
    assert RemoteControlPlane.wait_ready(BOX, seconds=0) is True
    _api(monkeypatch, (200, {}))
    assert RemoteControlPlane.wait_ready(BOX, seconds=0) is False
    _api(monkeypatch, (200, ["not", "a", "dict"]))
    assert RemoteControlPlane.wait_ready(BOX, seconds=0) is None


def test_remote_control_plane_wait_ready_slees_between_polls(monkeypatch):
    now = 1000.0

    def fake_monotonic():
        nonlocal now
        now += 1.0
        return now

    sleeps = []
    monkeypatch.setattr("dreamference.remote.remote_control_plane.time.monotonic", fake_monotonic)
    monkeypatch.setattr(
        "dreamference.remote.remote_control_plane.time.sleep",
        lambda s: sleeps.append(s),
    )
    _api(monkeypatch, (200, {"setup_required": True}))
    assert RemoteControlPlane.wait_ready(BOX, seconds=10) is True
    assert sleeps == []
    now = 1000.0
    _api(monkeypatch, (0, {"error": "refused"}))
    assert RemoteControlPlane.wait_ready(BOX, seconds=10) is None
    assert len(sleeps) > 0 and all(s == 2 for s in sleeps)


# -- the management API


def test_a_refused_first_setup_gives_no_token_and_the_password_stays_private(monkeypatch):
    _api(monkeypatch, (403, {"error": "setup done"}))
    assert RemoteControlPlane.bootstrap(BOX, "node1") is None
    password = RemoteSettings.path("owner-password")
    import os

    if os.name == "nt":
        from dreamference.node.service_key import is_private_path

        assert is_private_path(password)
    else:
        assert stat.S_IMODE(password.stat().st_mode) == 0o600


def test_a_setup_reply_without_a_token_is_refused(monkeypatch):
    _api(monkeypatch, (200, {"user_id": "u1"}))
    assert RemoteControlPlane.bootstrap(BOX, "node1") is None


@pytest.mark.parametrize("body", [[], ["x"], "text", None, 5])
def test_a_reply_that_is_not_an_object_is_a_refusal_not_a_raise(monkeypatch, body):
    _api(monkeypatch, (200, body))
    assert RemoteControlPlane.bootstrap(BOX, "node1") is None
    assert RemoteControlPlane.renew_token(BOX, "tok", "u1") is None
    assert RemoteControlPlane.setup_key(BOX, "tok", "phone") is None


def test_a_setup_reply_missing_the_owners_id_is_refused_not_raised(monkeypatch):
    _api(monkeypatch, (200, {"personal_access_token": "pat"}))
    assert RemoteControlPlane.bootstrap(BOX, "node1") is None


def test_a_renewal_without_an_owner_in_the_user_list_gives_none(monkeypatch):
    _api(monkeypatch, (200, [{"id": "u2", "role": "admin"}, "junk", 3]))
    assert RemoteControlPlane.renew_token(BOX, "tok") is None
    _api(monkeypatch, (500, {"error": "x"}))
    assert RemoteControlPlane.renew_token(BOX, "tok") is None


def test_an_owner_entry_without_an_id_is_refused_not_raised(monkeypatch):
    _api(monkeypatch, (200, [{"role": "owner"}]))
    assert RemoteControlPlane.renew_token(BOX, "tok") is None


def test_a_refused_renewal_keeps_the_old_tokens(monkeypatch):
    calls = _api(monkeypatch, (401, {"error": "no"}))
    assert RemoteControlPlane.renew_token(BOX, "tok", "u1") is None
    assert [method for method, *_ in calls] == ["POST"], "nothing is deleted after a refusal"


def test_pruning_deletes_only_the_nodes_older_tokens_and_the_setup_token(monkeypatch):
    tokens = [
        {"id": "new", "name": "ragon-node-20151029"},
        {"id": "old", "name": "ragon-node-20140101"},
        {"id": "setup", "name": "setup-token"},
        {"id": "mine", "name": "my own automation"},
    ]
    calls = _api(monkeypatch, lambda method, path: (200, tokens if method == "GET" else {}))
    RemoteControlPlane.prune_tokens(BOX, "tok", "u1", "new")
    deleted = [path for method, path, *_ in calls if method == "DELETE"]
    assert deleted == ["/api/users/u1/tokens/old", "/api/users/u1/tokens/setup"]


def test_pruning_without_the_new_tokens_id_deletes_nothing(monkeypatch):
    calls = _api(monkeypatch, (200, [{"id": "a", "name": "ragon-node-1"}]))
    RemoteControlPlane.prune_tokens(BOX, "tok", "u1", None)
    assert calls == []


def test_a_token_list_that_is_not_a_list_is_left_alone(monkeypatch):
    calls = _api(monkeypatch, (200, {"error": "x"}))
    RemoteControlPlane.prune_tokens(BOX, "tok", "u1", "new")
    assert [method for method, *_ in calls] == ["GET"]


def test_a_token_list_with_junk_entries_is_pruned_without_a_raise(monkeypatch):
    calls = _api(
        monkeypatch, lambda method, path: (200, [None, "x", {"id": "o", "name": "setup-token"}])
    )
    RemoteControlPlane.prune_tokens(BOX, "tok", "u1", "new")
    assert [path for method, path, *_ in calls if method == "DELETE"] == ["/api/users/u1/tokens/o"]


def test_a_refused_setup_key_gives_none(monkeypatch):
    _api(monkeypatch, (403, {"error": "forbidden"}))
    assert RemoteControlPlane.setup_key(BOX, "tok", "phone") is None
    _api(monkeypatch, (200, {}))
    assert RemoteControlPlane.setup_key(BOX, "tok", "phone") is None


def test_a_setup_key_is_one_use_and_expires(monkeypatch):
    calls = _api(monkeypatch, (200, {"key": "K"}))
    assert RemoteControlPlane.setup_key(BOX, "tok", "phone", minutes=3) == "K"
    body = calls[0][2]
    assert body["usage_limit"] == 1 and body["type"] == "one-off" and body["expires_in"] == 180
    assert body["auto_groups"] == []


def test_the_peer_list_is_none_unless_management_answers_with_a_list(monkeypatch):
    _api(monkeypatch, (200, [{"id": "p"}]))
    assert RemoteControlPlane.peers(BOX, "tok") == [{"id": "p"}]
    _api(monkeypatch, (200, {"error": "x"}))
    assert RemoteControlPlane.peers(BOX, "tok") is None
    _api(monkeypatch, (0, {"error": "x"}))
    assert RemoteControlPlane.peers(BOX, "tok") is None


def test_a_peer_is_deleted_only_on_a_200(monkeypatch):
    calls = _api(monkeypatch, (200, {}))
    assert RemoteControlPlane.delete_peer(BOX, "tok", "p1") is True
    assert calls[0][:2] == ("DELETE", "/api/peers/p1")
    _api(monkeypatch, (404, {}))
    assert RemoteControlPlane.delete_peer(BOX, "tok", "p1") is False


def test_a_rewrite_without_the_secret_or_the_store_key_writes_nothing():
    assert RemoteControlPlane.rewrite_config(BOX) is False
    RemoteSettings.write_private("relay-secret", "s")
    assert RemoteControlPlane.rewrite_config(BOX) is False
    assert not RemoteSettings.path("server", "config.yaml").exists()


class _StandInPeer:
    """Disposable loopback TCP listener representing a joined peer's live session."""

    def __init__(self, name: str, domain: str = "netbird.selfhosted"):
        self.name = name
        self.dns_label = f"{name}.{domain}"
        self._sock: socket.socket | None = socket.socket()
        self._sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self._sock.bind(("127.0.0.1", 0))
        self._sock.listen(16)
        self.port = int(self._sock.getsockname()[1])
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    def _serve(self) -> None:
        assert self._sock is not None
        self._sock.settimeout(0.1)
        while not self._stop.is_set():
            try:
                conn, _ = self._sock.accept()
            except TimeoutError:
                continue
            except OSError:
                break
            conn.close()

    def stop(self) -> None:
        self._stop.set()
        if self._sock is not None:
            with contextlib.suppress(OSError):
                self._sock.close()
            self._sock = None
        self._thread.join(timeout=5)


class _RunningControlPlane:
    """Disposable loopback TLS management server backed by live peer probes."""

    def __init__(self, dns_name: str, *, probe_peers: bool = True, stored_connected: bool = True):
        assert RemoteCertificateAuthority.ensure(dns_name)
        issued = RemoteCertificateAuthority.issue("control-plane", [dns_name])
        assert issued is not None
        cert_path, key_path = issued
        self.dns_name = dns_name
        self.token = "tok-" + secrets.token_hex(8)
        self.probe_peers = probe_peers
        self.stored_connected = stored_connected
        self._lock = threading.Lock()
        self._setup_keys: dict[str, str] = {}
        self._peers: dict[str, dict] = {}
        tls_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls_ctx.load_cert_chain(certfile=str(cert_path), keyfile=str(key_path))
        self._server = HTTPServer(("127.0.0.1", 0), self._make_handler())
        self.port = int(self._server.server_address[1])
        self._server.socket = tls_ctx.wrap_socket(self._server.socket, server_side=True)
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()

    @staticmethod
    def _probe_port(port: int) -> bool:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=1.0):
                return True
        except OSError:
            return False

    def join_peer(self, setup_key: str, peer: _StandInPeer, os_name: str = "Linux") -> dict:
        context = ssl.create_default_context(
            cafile=str(RemoteCertificateAuthority.ca_certificate())
        )
        conn = RemoteControlPlane._Connection(self.port, self.dns_name, context, timeout=5.0)
        try:
            conn.request(
                "POST",
                "/api/peers/join",
                body=json.dumps(
                    {
                        "setup_key": setup_key,
                        "name": peer.name,
                        "dns_label": peer.dns_label,
                        "port": peer.port,
                        "os": os_name,
                    }
                ),
                headers={"Content-Type": "application/json"},
            )
            reply = conn.getresponse()
            raw = reply.read()
        finally:
            conn.close()
        assert reply.status == 200, raw
        return json.loads(raw)

    def handle_get_peers(self, authorized: bool) -> tuple[int, object]:
        if not authorized:
            return 401, {"error": "unauthorized"}
        with self._lock:
            entries = [dict(entry) for entry in self._peers.values()]
        reported = []
        for entry in entries:
            port = entry.pop("port")
            live = self._probe_port(port) if self.probe_peers else bool(entry.get("connected"))
            entry["connected"] = live
            if live:
                entry["last_seen"] = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
            reported.append(entry)
        return 200, reported

    def handle_post(self, path: str, body: dict, authorized: bool) -> tuple[int, object]:
        if path == "/api/setup-keys":
            if not authorized:
                return 401, {"error": "unauthorized"}
            key = "nbk-" + secrets.token_hex(8)
            with self._lock:
                self._setup_keys[key] = str(body.get("name") or "")
            return 200, {"key": key}
        if path == "/api/peers/join":
            key = str(body.get("setup_key") or "")
            with self._lock:
                if key not in self._setup_keys:
                    return 403, {"error": "invalid setup key"}
                del self._setup_keys[key]
                peer_id = f"peer-{len(self._peers) + 1}"
                record = {
                    "id": peer_id,
                    "name": body["name"],
                    "dns_label": body["dns_label"],
                    "port": int(body["port"]),
                    "connected": self.stored_connected,
                    "os": body.get("os", "Linux"),
                    "last_seen": "2026-01-01T00:00:00Z",
                }
                self._peers[peer_id] = record
            return 200, {"id": peer_id, "dns_label": record["dns_label"]}
        return 404, {"error": "not found"}

    def _make_handler(self) -> type[BaseHTTPRequestHandler]:
        plane = self

        class Handler(BaseHTTPRequestHandler):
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
                return self.headers.get("Authorization") == f"Token {plane.token}"

            def do_GET(self) -> None:
                if self.path != "/api/peers":
                    self._reply(404, {"error": "not found"})
                    return
                status, payload = plane.handle_get_peers(self._authorized())
                self._reply(status, payload)

            def do_POST(self) -> None:
                size = int(self.headers.get("Content-Length") or "0")
                body = json.loads(self.rfile.read(size)) if size else {}
                status, payload = plane.handle_post(self.path, body, self._authorized())
                self._reply(status, payload)

        return Handler

    def close(self) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(timeout=5)


@pytest.mark.skipif(shutil.which("openssl") is None, reason="openssl is not installed")
def test_running_control_plane_probes_a_joined_stand_in_peer_before_and_after_it_stops(
    monkeypatch,
):
    plane = _RunningControlPlane(BOX)
    peer = _StandInPeer("laptop")
    try:
        monkeypatch.setattr(control_plane_module, "CONTROL_PLANE_PORT", plane.port)
        key = RemoteControlPlane.setup_key(BOX, plane.token, "laptop")
        assert key is not None
        plane.join_peer(key, peer)
        while_up = RemoteControlPlane.peers(BOX, plane.token)
        assert while_up is not None and len(while_up) == 1
        assert while_up[0]["name"] == "laptop" and while_up[0]["connected"] is True

        peer.stop()
        after_stop = RemoteControlPlane.peers(BOX, plane.token)
        assert after_stop is not None and len(after_stop) == 1
        assert after_stop[0]["name"] == "laptop" and after_stop[0]["connected"] is False
    finally:
        peer.stop()
        plane.close()


@pytest.mark.skipif(shutil.which("openssl") is None, reason="openssl is not installed")
def test_control_plane_reachability_check_fails_when_peers_reads_stored_record_instead_of_probing(
    monkeypatch,
):
    def assert_reachable_then_unreachable(plane: _RunningControlPlane, peer: _StandInPeer) -> None:
        while_up = RemoteControlPlane.peers(BOX, plane.token)
        assert while_up is not None and while_up[0]["connected"] is True
        peer.stop()
        after_stop = RemoteControlPlane.peers(BOX, plane.token)
        assert after_stop is not None and after_stop[0]["connected"] is False, (
            f"expected stopped peer connected=False, got {after_stop!r}"
        )

    plane = _RunningControlPlane(BOX, probe_peers=False, stored_connected=True)
    peer = _StandInPeer("laptop")
    try:
        monkeypatch.setattr(control_plane_module, "CONTROL_PLANE_PORT", plane.port)
        key = RemoteControlPlane.setup_key(BOX, plane.token, "laptop")
        assert key is not None
        plane.join_peer(key, peer)
        with pytest.raises(AssertionError, match="expected stopped peer connected=False"):
            assert_reachable_then_unreachable(plane, peer)
    finally:
        peer.stop()
        plane.close()


def _cli_exit(argv: list[str]) -> int:
    from dreamference.cli import main as cli_main

    with pytest.raises(SystemExit) as caught:
        cli_main(argv)
    code = caught.value.code
    return 0 if code is None else int(code)


def _wire_live_status_seams(monkeypatch, plane_port: int) -> None:
    import dreamference.remote.remote_access as remote_access_module
    import dreamference.remote.remote_box as remote_box_module
    import dreamference.remote.remote_control_plane as control_plane_module

    monkeypatch.setattr(control_plane_module, "CONTROL_PLANE_PORT", plane_port)
    monkeypatch.setattr(remote_box_module, "BOX_PUBLIC_PORT", plane_port)
    monkeypatch.setattr(remote_access_module, "BOX_PUBLIC_PORT", plane_port)
    monkeypatch.setattr(
        RemoteBox,
        "unit_states",
        classmethod(lambda cls, d, ssh_to=None: {"haproxy": "active", "relay": "active"}),
    )
    original_create = socket.create_connection

    def loopback_box_connection(address, *args, **kwargs):
        host, port = address
        if host == BOX and port == plane_port:
            return original_create(("127.0.0.1", port), *args, **kwargs)
        return original_create(address, *args, **kwargs)

    monkeypatch.setattr(remote_box_module.socket, "create_connection", loopback_box_connection)
    real_handshake = RemoteBox._handshake.__func__
    monkeypatch.setattr(
        RemoteBox,
        "_handshake",
        classmethod(
            lambda cls, host, port, server_name, ca_file, timeout=10, expected=None: (
                "closed"
                if server_name == remote_box_module.OTHER_NAME
                else real_handshake(
                    cls, host, port, server_name, ca_file, timeout=timeout, expected=expected
                )
            )
        ),
    )
    monkeypatch.setattr(RemoteTunnel, "state", classmethod(lambda cls: "active"))
    monkeypatch.setattr(RemoteControlPlane, "running", classmethod(lambda cls: True))


def _assert_live_peer_reachability_transition(capsys) -> None:
    """Assert `ragon-admin remote status` and `remote peers` report reachable, then unreachable."""
    assert _cli_exit(["remote", "status"]) == 0
    status_up = capsys.readouterr().out
    assert "Peers:      2 enrolled, 2 connected (ragon-admin remote peers)" in status_up

    assert _cli_exit(["remote", "peers"]) == 0
    peers_up = capsys.readouterr().out.splitlines()
    laptop_up = next(line for line in peers_up if line.strip().startswith("laptop "))
    assert "connected" in laptop_up and "last seen" not in laptop_up


def _assert_stopped_peer_reported_unreachable(capsys) -> None:
    assert _cli_exit(["remote", "status"]) == 0
    status_down = capsys.readouterr().out
    assert "Peers:      2 enrolled, 1 connected (ragon-admin remote peers)" in status_down

    assert _cli_exit(["remote", "peers"]) == 0
    peers_down = capsys.readouterr().out.splitlines()
    laptop_down = next(line for line in peers_down if line.strip().startswith("laptop "))
    assert "last seen" in laptop_down and " connected " not in laptop_down


@pytest.mark.skipif(shutil.which("openssl") is None, reason="openssl is not installed")
def test_remote_status_and_peers_report_joined_stand_in_peer_reachable_then_unreachable(
    monkeypatch, capsys
):
    plane = _RunningControlPlane(BOX)
    node_peer = _StandInPeer(f"ragon-{NODE_ID}")
    laptop_peer = _StandInPeer("laptop")
    try:
        RemoteSettings.write(
            {
                "dns_name": BOX,
                "overlay_name": f"ragon-{NODE_ID}.netbird.selfhosted",
                "overlay_domain": "netbird.selfhosted",
                "node_peer": True,
            }
        )
        RemoteSettings.write_private("admin-token", plane.token + "\n")
        _wire_live_status_seams(monkeypatch, plane.port)

        node_key = RemoteControlPlane.setup_key(BOX, plane.token, f"ragon-{NODE_ID}")
        laptop_key = RemoteControlPlane.setup_key(BOX, plane.token, "laptop")
        assert node_key is not None and laptop_key is not None
        plane.join_peer(node_key, node_peer)
        plane.join_peer(laptop_key, laptop_peer)

        _assert_live_peer_reachability_transition(capsys)

        laptop_peer.stop()
        _assert_stopped_peer_reported_unreachable(capsys)

        node_peer.stop()
        assert _cli_exit(["remote", "status"]) == 0
        assert (
            "Peers:      2 enrolled, 0 connected (ragon-admin remote peers)"
            in capsys.readouterr().out
        )
    finally:
        laptop_peer.stop()
        node_peer.stop()
        plane.close()


@pytest.mark.skipif(shutil.which("openssl") is None, reason="openssl is not installed")
def test_reachability_assertion_fails_when_status_reads_stored_record_instead_of_probing(
    monkeypatch, capsys
):
    plane = _RunningControlPlane(BOX)
    node_peer = _StandInPeer(f"ragon-{NODE_ID}")
    laptop_peer = _StandInPeer("laptop")
    try:
        _wire_live_status_seams(monkeypatch, plane.port)
        node_key = RemoteControlPlane.setup_key(BOX, plane.token, f"ragon-{NODE_ID}")
        laptop_key = RemoteControlPlane.setup_key(BOX, plane.token, "laptop")
        assert node_key is not None and laptop_key is not None
        plane.join_peer(node_key, node_peer)
        plane.join_peer(laptop_key, laptop_peer)

        stored_snapshot = RemoteControlPlane.peers(BOX, plane.token)
        assert stored_snapshot is not None
        RemoteSettings.write(
            {
                "dns_name": BOX,
                "overlay_name": f"ragon-{NODE_ID}.netbird.selfhosted",
                "overlay_domain": "netbird.selfhosted",
                "node_peer": True,
                "peers": stored_snapshot,
            }
        )
        RemoteSettings.write_private("admin-token", plane.token + "\n")

        _assert_live_peer_reachability_transition(capsys)

        laptop_peer.stop()
        monkeypatch.setattr(
            RemoteControlPlane,
            "peers",
            classmethod(lambda cls, dns_name, token: (RemoteSettings.read() or {}).get("peers")),
        )
        with pytest.raises(AssertionError, match="2 enrolled, 1 connected"):
            _assert_stopped_peer_reported_unreachable(capsys)
    finally:
        laptop_peer.stop()
        node_peer.stop()
        plane.close()
