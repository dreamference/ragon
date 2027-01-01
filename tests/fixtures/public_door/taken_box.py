"""The box in the hands of someone else: it orders a certificate for the primary's name.

taken_box.py account DIRECTORY            the address of the box's own account at the authority
taken_box.py certificate DIRECTORY NAME   order with that account, answering on the box's port 80;
                                          prints the key and the chain as one PEM text
"""

import socket
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec

from dreamference.remote.remote_public_acme import AcmeClient
from dreamference.remote.remote_public_acme_http import UrllibTransport

ACCOUNT_KEY = Path("/rig/box-account.pem")
CHALLENGES = "/.well-known/acme-challenge/"


class Answers:
    """The challenge answers, in the two calls the ACME client makes on the primary's store."""

    def __init__(self) -> None:
        self.held: dict[str, str] = {}

    def put_challenge(self, token: str, authorisation: str) -> None:
        self.held[CHALLENGES + token] = authorisation

    def drop_challenge(self, token: str) -> None:
        self.held.pop(CHALLENGES + token, None)


def client(directory: str) -> AcmeClient:
    """The box's own account: its key is made once."""
    if not ACCOUNT_KEY.exists():
        pem = ec.generate_private_key(ec.SECP256R1()).private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.PKCS8,
            serialization.NoEncryption(),
        )
        ACCOUNT_KEY.touch(mode=0o600)
        ACCOUNT_KEY.write_bytes(pem)
    key = serialization.load_pem_private_key(ACCOUNT_KEY.read_bytes(), None)
    return AcmeClient(
        directory, UrllibTransport(), key, sleep=lambda seconds: time.sleep(min(seconds, 0.1))
    )


def account(directory: str) -> None:
    sys.stdout.write(client(directory).register())


def certificate(directory: str, name: str) -> None:
    answers = Answers()

    class Challenge(BaseHTTPRequestHandler):
        def do_GET(self) -> None:
            text = answers.held.get(self.path)
            self.send_response(404 if text is None else 200)
            self.end_headers()
            self.wfile.write((text or "").encode())

    class Server(ThreadingHTTPServer):
        address_family = socket.AF_INET6  # and IPv4 with it

    server = Server(("::", 80), Challenge)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    issued = client(directory).obtain(name, answers)
    for pem in (issued.key_pem, issued.chain_pem):
        sys.stdout.write(pem if isinstance(pem, str) else pem.decode())


if __name__ == "__main__":
    {"account": account, "certificate": certificate}[sys.argv[1]](*sys.argv[2:])
