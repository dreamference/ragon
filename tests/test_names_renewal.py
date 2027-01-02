"""CT-5 with release lego, loopback ACME and Cloudflare, and the certificate clock."""

import base64
import contextlib
import hashlib
import json
import os
import ssl
import struct
import sys
import threading
import time
from contextlib import contextmanager
from datetime import datetime, timedelta
from functools import partial
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from socketserver import BaseRequestHandler, UDPServer

import public_web_acme_standin as acme
import pytest
from certificate_clock import CertificateClock, certificate_clock  # noqa: F401
from cryptography import x509
from cryptography.hazmat.primitives import serialization
from test_certificate_live_reload import Listener, cert, eventually, install

LEGO = os.environ.get("RAGON_NAMES_TEST_LEGO")


@pytest.fixture
def release_lego() -> str:
    if not LEGO:
        pytest.skip("use runs/7206-s14.sh with release lego")
    return LEGO


@contextmanager
def serve(server):
    with server:
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join()


class Authority(acme.StandInAuthority):
    """Use the shared ACME fixture with a DNS validation and a UTC rate limit."""

    def __init__(self, listener: Listener, name: str) -> None:
        super().__init__(lambda *_: None, lambda: listener.clock.epoch - 1)
        self.ca_key = listener.ca[1]
        self.knobs.offer_http01 = False
        self.clock = listener.clock
        self.name = name
        self.calls: list[str] = []
        self.txt: str | None = None
        self.provider_broken = True
        self.retry_at: datetime | None = None

    def _challenge(self, url):
        number = url.rsplit("dns", 1)[1]
        record = self.authz[f"{acme.BASE}/authz/{number}"]
        proof = hashlib.sha256(f"dnstoken.{self.thumbprint()}".encode()).digest()
        expected = base64.urlsafe_b64encode(proof).decode().rstrip("=")
        assert self.txt == f'"{expected}"'
        record["status"] = "valid"
        return 200, record["challenges"][0] | {"status": "valid"}, {}

    def _new_order(self, payload, who):
        if self.retry_at is not None and self.clock.now < self.retry_at:
            return (
                429,
                {
                    "type": "urn:ietf:params:acme:error:rateLimited",
                    "status": 429,
                    "detail": f"test limit, retry after {self.retry_at:%Y-%m-%d %H:%M:%S} UTC.",
                },
                {"retry-after": str(int((self.retry_at - self.clock.now).total_seconds()))},
            )
        return super()._new_order(payload, who)

    def cloudflare(self, method: str, path: str, body: bytes):
        self.calls.append(method)
        if self.provider_broken:
            return acme.reply(
                403, {"success": False, "errors": [{"message": "fixture-child-output"}]}
            )
        if method == "POST":
            self.txt = json.loads(body)["content"]
        elif method == "DELETE":
            self.txt = None
        item = {"id": "test-id", "name": self.name}
        return acme.reply(
            200, {"success": True, "result": item if "/dns_records" in path else [item]}
        )


class DNS(BaseRequestHandler):
    def handle(self):
        request, sock = self.request
        question = request[12 : request.index(b"\0", 12) + 5]
        soa = question[-4:-2] == b"\0\x06" and question.startswith(b"\x05names")
        answer = b""
        if soa:
            rdata = b"\xc0\x0c\xc0\x0c" + struct.pack("!5I", 1, 60, 60, 60, 60)
            answer = b"\xc0\x0c" + struct.pack("!HHIH", 6, 1, 60, len(rdata)) + rdata
        header = struct.pack("!5H", 0x8180, 1, bool(answer), 0, 0)
        sock.sendto(request[:2] + header + question + answer, self.client_address)


def http_handler(authority: Authority) -> type[BaseHTTPRequestHandler]:
    class HTTP(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def respond(self):
            body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            if self.path.startswith("/cf/"):
                assert self.headers["Authorization"] == "Bearer fixture-bearer"
                reply = authority.cloudflare(self.command, self.path, body)
            else:
                headers = dict(self.headers)
                if self.path.startswith("/cert/"):
                    headers.setdefault("Accept", "application/pem-certificate-chain")
                reply = authority.request(self.command, acme.BASE + self.path, body, headers)
            self.send_response(reply.status)
            for key, value in reply.headers.items():
                self.send_header(key, value)
            self.send_header("Content-Length", str(len(reply.body)))
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(reply.body)

        do_GET = do_HEAD = do_POST = do_DELETE = respond  # noqa: N815

    return HTTP


def lego_wrapper(listener: Listener, release_lego: str, base: str, dns_port: int) -> Path:
    wrapper = listener.path / "lego-5.5.2"
    wrapper.write_text(
        f"#!{sys.executable}\nimport os, sys\n"
        "args = sys.argv[1:]\n"
        "if args != ['--version']:\n"
        " assert os.environ.get('CLOUDFLARE_DNS_API_TOKEN_FILE')\n"
        " assert not (set(os.environ) - {'CLOUDFLARE_DNS_API_TOKEN_FILE', 'LC_CTYPE'})\n"
        f" with open({str(listener.path / 'attempts')!r}, 'a') as f: f.write('run\\n')\n"
        f" args[args.index('--server')+1] = {base + '/directory'!r}\n"
        f" args[1:1] = ['--dns.resolvers', 'localhost:{dns_port}', "
        "'--dns.propagation.disable-ans', '--dns.propagation.disable-rns']\n"
        f" os.environ['CLOUDFLARE_BASE_URL'] = {base + '/cf'!r}\n"
        f" os.environ['LEGO_CA_CERTIFICATES'] = {str(listener.ca_file)!r}\n"
        f" os.environ['SSL_CERT_FILE'] = {str(listener.ca_file)!r}\n"
        f"os.execv({release_lego!r}, [{release_lego!r}, *args])\n",
        encoding="ascii",
    )
    wrapper.chmod(0o700)
    return wrapper


@contextmanager
def local_lego(
    listener: Listener, release_lego: str, authority: Authority, monkeypatch: pytest.MonkeyPatch
):
    with (
        UDPServer(("localhost", 0), DNS) as dns,
        HTTPServer(("localhost", 0), http_handler(authority)) as server,
    ):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        acme_cert = listener.path / "authority.pem"
        acme_key = listener.path / "authority.key"
        acme_cert.write_bytes(listener.chain_for(listener.new[0]))
        acme_key.write_bytes(listener.key_for(listener.new[1]))
        context.load_cert_chain(acme_cert, acme_key)
        server.socket = context.wrap_socket(server.socket, server_side=True)
        monkeypatch.setattr(acme, "BASE", f"https://localhost:{server.server_port}")
        wrapper = lego_wrapper(listener, release_lego, acme.BASE, dns.server_address[1])
        with serve(dns), serve(server):
            yield wrapper


def served_serial(listener: Listener) -> int:
    client = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    client.check_hostname = False
    client.verify_mode = ssl.CERT_NONE
    with listener.connect(client) as conn:
        return x509.load_der_x509_certificate(conn.getpeercert(binary_form=True)).serial_number


@pytest.fixture
def renewal_listener(tmp_path: Path, certificate_clock: CertificateClock) -> Listener:  # noqa: F811
    listener = Listener(tmp_path, certificate_clock)
    listener.old = cert("names.test", 2, listener.end, listener.ca)
    install(listener.chain, listener.chain_for(listener.old[0]))
    install(listener.key, listener.key_for(listener.old[1]))
    return listener


def renewal_settings(listener: Listener, wrapper: Path) -> dict[str, str]:
    credential = listener.path / "dns-credential"
    credential.write_text("fixture-bearer", encoding="ascii")
    credential.chmod(0o600)
    return {
        "RAGON_NAMES_CLOUDFLARE_TOKEN_FILE": str(credential),
        "RAGON_NAMES_CERT_NAME": "names.test",
        "RAGON_NAMES_LEGO": str(wrapper),
        "SSL_CERT_FILE": str(listener.ca_file),
    }


def test_ct5_names_renews_through_dns_and_authority_failures(
    renewal_listener: Listener,
    release_lego: str,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    listener = renewal_listener
    name = "names.test"
    attempts = listener.path / "attempts"
    authority = Authority(listener, name)
    issued = authority.issued
    with local_lego(listener, release_lego, authority, monkeypatch) as wrapper:
        settings = renewal_settings(listener, wrapper)
        settings["CLOUDFLARE_DNS_API_TOKEN"] = "fixture-never-inherited"
        credential = Path(settings["RAGON_NAMES_CLOUDFLARE_TOKEN_FILE"])
        credential.chmod(0o644)

        def failure_count():
            return listener.text().count("certificate renewal failed")

        serial = partial(served_serial, listener)

        with listener.running(settings=settings):
            eventually(failure_count, lambda n: n == 1)
            assert not attempts.exists()
            assert serial() == 2
            credential.chmod(0o600)
            listener.clock.advance(timedelta(hours=1))
            eventually(failure_count, lambda n: n == 2)
            assert authority.calls and not issued and serial() == 2
            authority.provider_broken = False
            authority.retry_at = listener.clock.now + timedelta(hours=5)
            listener.clock.advance(timedelta(hours=1))
            eventually(failure_count, lambda n: n == 3)
            assert len(attempts.read_text().splitlines()) == 2
            assert serial() == 2

        with listener.running(settings=settings):
            listener.clock.advance(timedelta(hours=3, minutes=59))
            time.sleep(1.5)
            assert len(attempts.read_text().splitlines()) == 2 and serial() == 2
            listener.clock.advance(timedelta(minutes=1))
            eventually(serial, lambda value: bool(issued) and value == issued[-1].serial_number)
            renewed = serial()
            assert "fixture-child-output" not in listener.text()
            assert "fixture-bearer" not in listener.text()
            assert listener.chain.read_bytes().startswith(
                listener.old[0].public_bytes(serialization.Encoding.PEM)
            )
            listener.clock.advance(timedelta(days=23))
            assert serial() == renewed

        with listener.running(settings=settings):
            assert serial() == renewed
            assert (listener.data / "acme").stat().st_mode & 0o777 == 0o700
            listener.clock.advance(timedelta(days=38))
            eventually(serial, lambda value: len(issued) == 2 and value == issued[-1].serial_number)
            assert serial() != renewed
            current = serial()
            (listener.data / "acme" / f"live-{name}.pem").unlink()
            eventually(listener.state, lambda value: value.get("reload_error"))
            assert serial() == current


@pytest.mark.parametrize("restart", [False, True], ids=["running", "restart"])
def test_ct5_names_recovers_from_future_deadline(
    renewal_listener: Listener, release_lego: str, monkeypatch: pytest.MonkeyPatch, restart: bool
) -> None:
    listener = renewal_listener
    authority = Authority(listener, "names.test")
    corrected = listener.clock.now + timedelta(days=1)
    listener.clock.advance(timedelta(days=365))
    with (
        local_lego(listener, release_lego, authority, monkeypatch) as wrapper,
        contextlib.ExitStack() as process,
    ):
        settings = renewal_settings(listener, wrapper)
        process.enter_context(listener.running(settings=settings))
        eventually(listener.text, lambda log: "certificate renewal failed" in log)
        assert authority.calls and not authority.issued
        if restart:
            process.close()
        authority.provider_broken = False
        listener.clock.set(corrected)
        if restart:
            process.enter_context(listener.running(settings=settings))
        eventually(
            partial(served_serial, listener),
            lambda serial: bool(authority.issued) and serial == authority.issued[-1].serial_number,
        )


def test_ct5_names_keeps_managed_pair_without_ordering(
    renewal_listener: Listener, release_lego: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    listener = renewal_listener
    authority = Authority(listener, "names.test")
    authority.provider_broken = False
    serial = partial(served_serial, listener)
    with local_lego(listener, release_lego, authority, monkeypatch) as wrapper:
        settings = renewal_settings(listener, wrapper)
        with listener.running(settings=settings):
            renewed = eventually(
                serial,
                lambda value: (
                    bool(authority.issued) and value == authority.issued[-1].serial_number
                ),
            )
        listener.clock.advance(timedelta(days=65))
        state = listener.data / "acme"
        for changes, mode in [
            ({"RAGON_NAMES_LEGO": "relative"}, 0o700),
            ({"RAGON_NAMES_CERT_NAME": ""}, 0o700),
            ({"RAGON_NAMES_CLOUDFLARE_TOKEN_FILE": None}, 0o700),
            ({}, 0o755),
        ]:
            state.chmod(mode)
            disabled = settings | changes
            with listener.running(
                settings={key: value for key, value in disabled.items() if value is not None}
            ):
                assert serial() == renewed
                time.sleep(1.2)
                assert (listener.path / "attempts").read_text().splitlines() == ["run"]


def test_ct5_names_refuses_replacement_that_loses_a_name(
    renewal_listener: Listener, release_lego: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    listener = renewal_listener
    old, key = cert(
        "names.test", 2, listener.end, listener.ca, dns_names=("names.test", "extra.names.test")
    )
    install(listener.chain, listener.chain_for(old))
    install(listener.key, listener.key_for(key))
    authority = Authority(listener, "names.test")
    authority.provider_broken = False
    with (
        local_lego(listener, release_lego, authority, monkeypatch) as wrapper,
        listener.running(settings=renewal_settings(listener, wrapper)),
    ):
        eventually(
            lambda: (served_serial(listener), listener.text().count("certificate renewal failed")),
            lambda result: result != (2, 0),
        )
        assert authority.issued
        assert served_serial(listener) == 2
        assert listener.text().count("certificate renewal failed") == 1
        assert not (listener.data / "acme" / "live-names.test.pem").exists()
