"""CT-5 with release lego, loopback ACME and Cloudflare, and the certificate clock."""

import base64
import hashlib
import json
import os
import ssl
import struct
import sys
import threading
import time
from contextlib import contextmanager
from datetime import timedelta
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from socketserver import BaseRequestHandler, UDPServer

import public_web_acme_standin as acme
from certificate_clock import certificate_clock  # noqa: F401
import pytest
from cryptography import x509
from cryptography.hazmat.primitives import serialization
from test_certificate_live_reload import Listener, eventually, listener  # noqa: F401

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


def test_ct5_names_renews_through_dns_and_authority_failures(
    listener: Listener,
    release_lego: str,
    monkeypatch: pytest.MonkeyPatch,  # noqa: F811
) -> None:
    name = "names.test"
    credential = listener.path / "dns-credential"
    credential.write_text("fixture-bearer", encoding="ascii")
    credential.chmod(0o644)
    attempts = listener.path / "attempts"
    calls = []
    txt = None
    provider_broken = True
    retry_at = None

    class Authority(acme.StandInAuthority):
        def _challenge(self, url):
            number = url.rsplit("dns", 1)[1]
            record = self.authz[f"{acme.BASE}/authz/{number}"]
            proof = hashlib.sha256(f"dnstoken.{self.thumbprint()}".encode()).digest()
            expected = base64.urlsafe_b64encode(proof).decode().rstrip("=")
            assert txt == f'"{expected}"'
            record["status"] = "valid"
            return 200, record["challenges"][0] | {"status": "valid"}, {}

        def _new_order(self, payload, who):
            if retry_at is not None and listener.clock.now < retry_at:
                return (
                    429,
                    {
                        "type": "urn:ietf:params:acme:error:rateLimited",
                        "status": 429,
                        "detail": f"test limit, retry after {retry_at:%Y-%m-%d %H:%M:%S} UTC.",
                    },
                    {"retry-after": str(int((retry_at - listener.clock.now).total_seconds()))},
                )
            return super()._new_order(payload, who)

    authority = Authority(lambda *_: None, lambda: listener.clock.epoch - 1)
    authority.ca_key = listener.ca[1]
    authority.knobs.offer_http01 = False
    issued = authority.issued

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

    class HTTP(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def respond(self):
            nonlocal txt
            body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
            if self.path.startswith("/cf/"):
                assert self.headers["Authorization"] == "Bearer fixture-bearer"
                calls.append(self.command)
                if self.command == "POST":
                    txt = json.loads(body)["content"]
                elif self.command == "DELETE":
                    txt = None
                if provider_broken:
                    reply = acme.reply(
                        403, {"success": False, "errors": [{"message": "fixture-child-output"}]}
                    )
                else:
                    item = {"id": "test-id", "name": name}
                    reply = acme.reply(
                        200,
                        {
                            "success": True,
                            "result": item if "/dns_records" in self.path else [item],
                        },
                    )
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

        do_GET = do_HEAD = do_POST = do_DELETE = respond

    with (
        serve(UDPServer(("localhost", 0), DNS)) as server_dns,
        serve(HTTPServer(("localhost", 0), HTTP)) as server,
    ):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(listener.chain, listener.key)
        server.socket = context.wrap_socket(server.socket, server_side=True)
        monkeypatch.setattr(acme, "BASE", f"https://localhost:{server.server_port}")
        wrapper = listener.path / "lego-5.5.2"
        wrapper.write_text(
            f"#!{sys.executable}\nimport os, sys\n"
            "args = sys.argv[1:]\n"
            "if args != ['--version']:\n"
            " assert os.environ.get('CLOUDFLARE_DNS_API_TOKEN_FILE')\n"
            " assert not (set(os.environ) - {'CLOUDFLARE_DNS_API_TOKEN_FILE', 'LC_CTYPE'})\n"
            f" with open({str(attempts)!r}, 'a') as f: f.write('run\\n')\n"
            f" args[args.index('--server')+1] = {acme.BASE + '/directory'!r}\n"
            f" args[1:1] = ['--dns.resolvers', 'localhost:{server_dns.server_address[1]}', "
            "'--dns.propagation.disable-ans', '--dns.propagation.disable-rns']\n"
            f" os.environ['CLOUDFLARE_BASE_URL'] = {acme.BASE + '/cf'!r}\n"
            f" os.environ['LEGO_CA_CERTIFICATES'] = {str(listener.ca_file)!r}\n"
            f" os.environ['SSL_CERT_FILE'] = {str(listener.ca_file)!r}\n"
            f"os.execv({release_lego!r}, [{release_lego!r}, *args])\n",
            encoding="ascii",
        )
        wrapper.chmod(0o700)
        settings = {
            "RAGON_NAMES_CLOUDFLARE_TOKEN_FILE": str(credential),
            "RAGON_NAMES_CERT_NAME": name,
            "RAGON_NAMES_LEGO": str(wrapper),
            "CLOUDFLARE_DNS_API_TOKEN": "fixture-never-inherited",
            "SSL_CERT_FILE": str(listener.ca_file),
        }

        def failure_count():
            return listener.text().count("certificate renewal failed")

        def serial():
            client = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
            client.check_hostname = False
            client.verify_mode = ssl.CERT_NONE
            with listener.connect(client) as conn:
                return x509.load_der_x509_certificate(
                    conn.getpeercert(binary_form=True)
                ).serial_number

        with listener.running(settings=settings):
            eventually(failure_count, lambda n: n == 1)
            assert not attempts.exists()
            assert serial() == 2
            credential.chmod(0o600)
            listener.clock.advance(timedelta(hours=1))
            eventually(failure_count, lambda n: n == 2)
            assert calls and not issued and serial() == 2
            provider_broken = False
            retry_at = listener.clock.now + timedelta(hours=5)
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
