"""#5708: the pinned lego against a loopback ACME stand-in that refuses another account's hint.

The stand-in refuses `replaces` as Let's Encrypt does: when the certificate it names was issued to
another account. Authorizations are already valid, so no DNS record and no provider is touched.
Signatures of the requests are not checked: only who asks matters here.
"""

import base64
import json
import os
import shutil
import ssl
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from dreamference.remote import RemotePublicCertificate
from dreamference.remote import remote_public_certificate as module

NAMES = {
    "public": ("box.example.test", "ragon-node"),
    "relay": ("relay.example.test", "ragon-relay"),
}
# What is left on each certificate the stand-in signs. Its renewal window is always open, so lego
# renews at both: above PUBLIC_RENEW_DAYS by the CA's information alone, below it either way.
LIFETIMES = (45, 20)
REFUSAL = (
    "Could not validate ARI 'replaces' field :: requester account did not request the certificate "
    "being replaced by this order"
)


def openssl(*args, data=None):
    return subprocess.run(["openssl", *args], input=data, capture_output=True, check=True).stdout


def unpad(text):
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


class Authority:
    def __init__(self, folder):
        self.folder, self.accounts, self.orders = folder, {}, []
        self.days = LIFETIMES[0]
        self.issued = {}  # serial's ARI half → the account that got it
        self.seen = []  # (account, carried `replaces`, accepted)
        openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=stand-in CA",
                "-keyout", str(folder / "ca.key"), "-out", str(folder / "ca.crt"))  # fmt: skip
        openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=localhost",
                "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1",
                "-keyout", str(folder / "tls.key"), "-out", str(folder / "tls.crt"))  # fmt: skip

    def sign(self, csr, name, account):
        request, leaf = self.folder / "csr.der", self.folder / "leaf.crt"
        request.write_bytes(csr)
        extensions = self.folder / "ext"
        extensions.write_text(f"subjectAltName=DNS:{name}\nauthorityKeyIdentifier=keyid\n")
        serial = len(self.issued) + 1
        openssl("x509", "-req", "-inform", "DER", "-in", str(request), "-CA", str(self.folder / "ca.crt"),
                "-CAkey", str(self.folder / "ca.key"), "-set_serial", str(serial), "-days", str(self.days),
                "-extfile", str(extensions), "-out", str(leaf))  # fmt: skip
        self.issued[base64.urlsafe_b64encode(bytes([serial])).decode().rstrip("=")] = account
        return leaf.read_bytes() + (self.folder / "ca.crt").read_bytes()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def reply(self, status, body, location=None, kind="application/json"):
        data = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        self.send_header(
            "Replay-Nonce", base64.urlsafe_b64encode(os.urandom(16)).decode().rstrip("=")
        )
        if location:
            self.send_header("Location", location)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def url(self, path):
        return f"https://localhost:{self.server.server_port}{path}"

    def do_HEAD(self):
        self.reply(200, b"")

    def do_GET(self):
        if self.path == "/dir":
            self.reply(200, {
                "newNonce": self.url("/nonce"), "newAccount": self.url("/account"),
                "newOrder": self.url("/order"), "revokeCert": self.url("/revoke"),
                "keyChange": self.url("/key"), "renewalInfo": self.url("/renewal-info"),
            })  # fmt: skip
        elif self.path.startswith("/renewal-info/"):
            window = {"start": "2020-01-01T00:00:00Z", "end": "2020-01-02T00:00:00Z"}
            self.reply(200, {"suggestedWindow": window})
        elif self.path == "/nonce":
            self.reply(204, b"")
        else:
            self.reply(404, {})

    def do_POST(self):
        authority = self.server.authority
        message = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        protected = json.loads(unpad(message["protected"]))
        payload = json.loads(unpad(message["payload"])) if message["payload"] else None
        kid = protected.get("kid")
        kind, _, number = self.path.strip("/").partition("/")
        if kind == "account" and not number:
            key = json.dumps(protected["jwk"], sort_keys=True)
            account = authority.accounts.setdefault(
                key, self.url(f"/account/{len(authority.accounts) + 1}")
            )
            self.reply(201, {"status": "valid"}, location=account)
        elif kind == "account":
            self.reply(200, {"status": "valid"}, location=self.url(self.path))
        elif kind == "order" and not number:
            replaces = payload.get("replaces")
            owner = authority.issued.get(replaces.rpartition(".")[2]) if replaces else None
            refused = bool(replaces) and owner != kid
            authority.seen.append((kid, bool(replaces), not refused))
            if refused:
                problem = {"type": "urn:ietf:params:acme:error:unauthorized", "detail": REFUSAL}
                problem["status"] = 403
                self.reply(403, problem, kind="application/problem+json")
                return
            authority.orders.append(
                {"account": kid, "identifiers": payload["identifiers"], "chain": None}
            )
            self.order(len(authority.orders), 201)
        elif kind == "order":
            self.order(int(number), 200)
        elif kind == "authz":
            identifier = authority.orders[int(number) - 1]["identifiers"][0]
            self.reply(200, {"status": "valid", "identifier": identifier, "challenges": []})
        elif kind == "finalize":
            order = authority.orders[int(number) - 1]
            name = order["identifiers"][0]["value"]
            order["chain"] = authority.sign(unpad(payload["csr"]), name, order["account"])
            self.order(int(number), 200)
        elif kind == "certificate":
            chain = authority.orders[int(number) - 1]["chain"]
            self.reply(200, chain, kind="application/pem-certificate-chain")
        else:
            self.reply(404, {})

    def order(self, number, status):
        order = self.server.authority.orders[number - 1]
        body = {
            "status": "valid" if order["chain"] else "ready",
            "identifiers": order["identifiers"],
            "authorizations": [self.url(f"/authz/{number}")],
            "finalize": self.url(f"/finalize/{number}"),
        }
        if order["chain"]:
            body["certificate"] = self.url(f"/certificate/{number}")
        self.reply(status, body, location=self.url(f"/order/{number}"))


def main():
    module.LOG.error = module.LOG.warning = print  # the reason of a refused step belongs in the log
    with tempfile.TemporaryDirectory() as temp:
        folder = Path(temp)
        authority = Authority(folder)
        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        server.authority = authority
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(folder / "tls.crt", folder / "tls.key")
        server.socket = context.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        os.environ["SSL_CERT_FILE"] = str(folder / "tls.crt")
        directory = f"https://localhost:{server.server_port}/dir"
        module.ACME_PRODUCTION = module.ACME_STAGING = directory
        token = folder / "dns-fixture"
        token.write_text("synthetic-dns-fixture\n")
        token.chmod(0o600)
        module.CLOUDFLARE_TOKEN_FILE = str(token)
        # The CAA record lives at Cloudflare; this run is about the order alone.
        RemotePublicCertificate.ensure_caa = classmethod(lambda cls, name, urls: True)
        # lego names an account's folder host_port; Let's Encrypt's URL has no port, this one has.
        RemotePublicCertificate.account_url = classmethod(account_url)
        try:
            for days in LIFETIMES:
                authority.days = days
                for case, (name, account) in NAMES.items():
                    run_case(authority, f"{case} at {days} days", f"d{days}.{name}", account)
        finally:
            server.shutdown()


def account_url(cls, staging=False, account_id="ragon-node"):
    for path in cls.folder(staging).glob(f"accounts/localhost_*/{account_id}/account.json"):
        return json.loads(path.read_text())["registration"]["accountURL"]
    return None


def run_case(authority, case, name, account):
    certificate, _ = RemotePublicCertificate.files(name)
    assert RemotePublicCertificate.obtain(name, account_id=account), f"{case}: first certificate"
    first = RemotePublicCertificate.fingerprint(certificate)

    # A normal renewal: the same account, the hint is sent and accepted.
    authority.seen.clear()
    assert RemotePublicCertificate.obtain(name, account_id=account), f"{case}: renewal"
    assert [seen[1:] for seen in authority.seen] == [(True, True)], (case, authority.seen)
    second = RemotePublicCertificate.fingerprint(certificate)
    assert second != first, f"{case}: nothing was renewed"

    # The account folder is made again (a restore elsewhere): the certificate stays, the account is new.
    shutil.rmtree(RemotePublicCertificate.folder() / "accounts")
    authority.seen.clear()
    assert RemotePublicCertificate.obtain(name, account_id=account), (
        f"{case}: renewal by a new account"
    )
    assert [seen[1:] for seen in authority.seen] == [(True, False), (False, True)], (
        case,
        authority.seen,
    )
    assert RemotePublicCertificate.fingerprint(certificate) != second, (
        f"{case}: nothing was renewed"
    )
    print(f"{case}: renewed by a new account on the second order, without the hint")


if __name__ == "__main__":
    main()
