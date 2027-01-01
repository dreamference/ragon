"""The provider transport: TLS trust, the imported CA, redirects, size and air-gap (spec §2)."""

import socket
import ssl
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

import pytest
from enterprise_certificates import make_certificates

from dreamference.accounts.accounts_enterprise_error import EnterpriseError
from dreamference.accounts.accounts_enterprise_http import MAX_ANSWER, EnterpriseHttp


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        """Quiet."""

    def do_GET(self):
        if self.path == "/redirect":
            self.send_response(302)
            self.send_header("Location", "/other")
            self.end_headers()
            return
        body = b"x" * (MAX_ANSWER + 1) if self.path == "/big" else b'{"ok": 1}'
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


class QuietServer(HTTPServer):
    def handle_error(self, request, client_address):
        """A refused handshake is what some tests want."""


@pytest.fixture
def server(tmp_path):
    ca_pem, cert, key = make_certificates(tmp_path, "localhost")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    httpd = QuietServer(("127.0.0.1", 0), Handler)
    httpd.socket = context.wrap_socket(httpd.socket, server_side=True)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    yield f"https://localhost:{httpd.server_port}", ca_pem
    httpd.shutdown()
    httpd.server_close()


def get(url, ca_pem, transport=None):
    return (transport or EnterpriseHttp())("GET", url, {}, None, ca_pem, time.monotonic() + 5)


def test_an_imported_ca_makes_the_provider_trusted_and_nothing_else_does(server):
    base, ca_pem = server

    assert get(base + "/", ca_pem) == (200, b'{"ok": 1}')
    with pytest.raises(EnterpriseError) as refused:
        get(base + "/", "")
    assert refused.value.code == "provider-tls"


def test_the_certificate_must_name_the_host(server):
    base, ca_pem = server

    with pytest.raises(EnterpriseError):
        get(base.replace("localhost", "127.0.0.1") + "/", ca_pem)


def test_a_redirect_is_not_followed_and_a_large_answer_is_refused(server):
    base, ca_pem = server

    assert get(base + "/redirect", ca_pem)[0] == 302
    with pytest.raises(EnterpriseError):
        get(base + "/big", ca_pem)


def test_only_https_is_contacted_and_the_deadline_holds(server):
    base, ca_pem = server

    with pytest.raises(EnterpriseError):
        get(base.replace("https", "http") + "/", ca_pem)
    with pytest.raises(EnterpriseError):
        EnterpriseHttp()("GET", base, {}, None, ca_pem, time.monotonic() - 1)


def test_air_gap_mode_refuses_a_public_address_before_connecting(monkeypatch):
    monkeypatch.setattr(
        socket,
        "getaddrinfo",
        lambda *a, **k: [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("93.184.216.34", 443))],
    )

    def connect(*args, **kwargs):
        raise AssertionError("connected")

    monkeypatch.setattr(socket, "create_connection", connect)

    with pytest.raises(EnterpriseError) as refused:
        get("https://idp.test/", "", EnterpriseHttp(lambda: True))
    assert refused.value.code == "airgapped"


@pytest.mark.xfail(strict=True, reason="bug #7097: another listener can answer the first address")
def test_every_resolved_address_is_tried(server, monkeypatch):
    base, ca_pem = server
    port = int(base.rsplit(":", 1)[1])
    unreachable = "127.0.0.2"
    found = [
        (socket.AF_INET, socket.SOCK_STREAM, 6, "", (address, port))
        for address in (unreachable, "127.0.0.1")
    ]
    resolve = socket.getaddrinfo
    monkeypatch.setattr(
        socket,
        "getaddrinfo",
        lambda host, *a, **k: found if host == "localhost" else resolve(host, *a, **k),
    )
    connect = socket.create_connection

    with QuietServer(("127.0.0.1", 0), Handler) as other:
        listener = threading.Thread(target=other.serve_forever, daemon=True)
        listener.start()

        def connect_to_fixture(address, timeout):
            if address == (unreachable, port):
                # Route the test's first address to a real unrelated HTTP listener.
                return connect(other.server_address, timeout)
            return connect(address, timeout)

        monkeypatch.setattr(socket, "create_connection", connect_to_fixture)
        try:
            assert get(base + "/", ca_pem)[0] == 200
        finally:
            other.shutdown()
            listener.join()
