"""Unit tests for EnterpriseConnection (spec §2 destination rule)."""

import http.client
import socket
import ssl
import threading

import pytest
from enterprise_certificates import make_certificates

from dreamference.accounts.accounts_enterprise_connection import EnterpriseConnection

HOST = "idp.example.invalid"


def _serve_tls_once(listener: socket.socket, server_ctx: ssl.SSLContext) -> None:
    client, _ = listener.accept()
    with client:
        try:
            with server_ctx.wrap_socket(client, server_side=True) as tls_client:
                tls_client.recv(1024)
                tls_client.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
        except ssl.SSLError:
            return


def test_init_stores_checked_addresses_tls_context_and_connection_fields():
    context = ssl.create_default_context()
    conn = EnterpriseConnection(HOST, 8443, ["192.0.2.1", "192.0.2.2"], context, 3.5)

    assert isinstance(conn, http.client.HTTPSConnection)
    assert (conn.host, conn.port, conn.timeout) == (HOST, 8443, 3.5)
    assert conn.addresses == ["192.0.2.1", "192.0.2.2"]
    assert conn.tls is context
    assert conn.sock is None


def test_connect_dials_first_checked_address_and_wraps_with_host_name(monkeypatch):
    context = ssl.create_default_context()
    dialed, wrapped = [], []
    raw_sock, tls_sock = object(), object()

    monkeypatch.setattr(
        socket,
        "create_connection",
        lambda addr, timeout: dialed.append((addr, timeout)) or raw_sock,
    )
    monkeypatch.setattr(
        context,
        "wrap_socket",
        lambda sock, server_hostname=None: wrapped.append((sock, server_hostname)) or tls_sock,
    )

    conn = EnterpriseConnection(HOST, 443, ["192.0.2.1", "192.0.2.2"], context, 2.5)
    conn.connect()

    assert dialed == [(("192.0.2.1", 443), 2.5)]
    assert wrapped == [(raw_sock, HOST)]
    assert conn.sock is tls_sock


def test_connect_falls_back_to_next_checked_address_after_oserror(monkeypatch):
    context = ssl.create_default_context()
    dialed = []
    raw_sock, tls_sock = object(), object()

    def dial(address, timeout):
        dialed.append(address)
        if address[0] == "192.0.2.1":
            raise ConnectionRefusedError("first refused")
        return raw_sock

    monkeypatch.setattr(socket, "create_connection", dial)
    monkeypatch.setattr(context, "wrap_socket", lambda sock, server_hostname=None: tls_sock)

    conn = EnterpriseConnection(HOST, 8443, ["192.0.2.1", "192.0.2.2", "192.0.2.3"], context, 1.5)
    conn.connect()

    assert dialed == [("192.0.2.1", 8443), ("192.0.2.2", 8443)]
    assert conn.sock is tls_sock


def test_connect_reraises_last_oserror_and_handles_empty_addresses(monkeypatch):
    context = ssl.create_default_context()

    def fail_all(address, timeout):
        if address[0] == "192.0.2.1":
            raise ConnectionRefusedError("first failed")
        raise TimeoutError("second timed out")

    monkeypatch.setattr(socket, "create_connection", fail_all)
    monkeypatch.setattr(context, "wrap_socket", lambda *a, **k: pytest.fail("wrapped"))

    conn = EnterpriseConnection(HOST, 443, ["192.0.2.1", "192.0.2.2"], context, 2.0)
    with pytest.raises(TimeoutError, match="second timed out"):
        conn.connect()
    assert conn.sock is None

    empty = EnterpriseConnection(HOST, 443, [], context, 2.0)
    with pytest.raises(OSError, match="no address"):
        empty.connect()
    assert empty.sock is None


def test_connect_verifies_tls_certificate_for_host_on_checked_loopback(tmp_path):
    ca_pem, cert, key = make_certificates(tmp_path, HOST)
    server_ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    server_ctx.load_cert_chain(cert, key)
    with socket.create_server(("127.0.0.1", 0)) as listener:
        port = listener.getsockname()[1]
        worker = threading.Thread(
            target=lambda: (
                _serve_tls_once(listener, server_ctx),
                _serve_tls_once(listener, server_ctx),
            ),
            daemon=True,
        )
        worker.start()

        trusted = ssl.create_default_context(cadata=ca_pem)
        conn = EnterpriseConnection(HOST, port, ["127.0.0.1"], trusted, 5.0)
        conn.request("GET", "/health")
        response = conn.getresponse()
        assert (response.status, response.read()) == (200, b"ok")
        conn.close()

        mismatch = EnterpriseConnection("127.0.0.1", port, ["127.0.0.1"], trusted, 5.0)
        with pytest.raises(ssl.SSLCertVerificationError):
            mismatch.connect()
        worker.join(timeout=5.0)
