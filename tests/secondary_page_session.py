"""Run by tests/test_secondary_page_browser.py in a namespace of its own: a browser at a secondary.

The namespace has one network, with an address that no machine has. The secondary's `ragon web` looks for its
primary there by mDNS, as it does at home; `Advert` answers for the primary what its avahi would.
Prints one JSON object with what each step showed. Usage: secondary_page_session.py <folder>
"""

import base64
import ctypes
import hashlib
import http.client
import json
import os
import socket
import struct
import subprocess
import sys
import threading
import time
from contextlib import ExitStack
from itertools import count
from pathlib import Path

from cryptography import x509
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

from tests.live_node import PASSWORD, AskPage, LiveNode
from tests.ragon_stand_in import StandInModel

ADDRESS = "192.0.2.1"
GROUP, MDNS = "224.0.0.251", 5353
HOST = "ragon-primary.local"  # the namespace's host name, `ragon-primary`
SERVICE = "_ragon-node._tcp.local"
# What `ragon-admin node enable` keeps: the node shares its web page with the network.
ADVERTISE = "from dreamference.node.node_settings import NodeSettings; NodeSettings.save(True)"


class NamedNode(LiveNode):
    """A node whose certificate also has the name that the network knows it by."""

    names = ("localhost", HOST)


class Advert:
    """Answers each mDNS question with the primary's advertisement while it is `up`."""

    def __init__(self, node, port, web):
        texts = [f"node={node}", "proto=1", "state=ready", "main=1", "role=primary", "auth=primary"]
        words = b"".join(bytes([len(text)]) + text.encode() for text in [*texts, f"web={web}"])
        name = f"ragon-primary.{SERVICE}"
        records = [
            self.record(SERVICE, 12, self.name(name)),
            self.record(name, 33, struct.pack(">HHH", 0, 0, port) + self.name(HOST)),
            self.record(name, 16, words),
            self.record(HOST, 1, socket.inet_aton(ADDRESS)),
        ]
        self.answer = struct.pack(">6H", 0, 0x8400, 0, len(records), 0, 0) + b"".join(records)
        self.up = True
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
        self.socket.bind(("", MDNS))
        here = socket.inet_aton(ADDRESS)
        self.socket.setsockopt(
            socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, socket.inet_aton(GROUP) + here
        )
        self.socket.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, here)
        threading.Thread(target=self.serve, daemon=True).start()

    @staticmethod
    def name(text):
        return b"".join(bytes([len(part)]) + part.encode() for part in text.split(".")) + b"\0"

    @classmethod
    def record(cls, owner, kind, data):
        return cls.name(owner) + struct.pack(">HHIH", kind, 1, 120, len(data)) + data

    def serve(self):
        while True:
            asked = self.socket.recv(9000)
            if self.up and not asked[2] & 0x80:  # a question
                self.socket.sendto(self.answer, (GROUP, MDNS))


def key_of(node):
    """The digest by which a browser is told to trust this node's own certificate and no other."""
    tls = node.home / ".local" / "share" / "dreamference" / "tls"
    certificate = x509.load_pem_x509_certificate((tls / "server.pem").read_bytes())
    key = certificate.public_key().public_bytes(Encoding.DER, PublicFormat.SubjectPublicKeyInfo)
    return base64.b64encode(hashlib.sha256(key).digest()).decode()


def answer_at(port):
    """Status, `Location` and text of the secondary's answer to a browser that asks for its page."""
    asked = http.client.HTTPConnection("127.0.0.1", port, timeout=30)
    asked.request("GET", "/", headers={"Accept": "text/html"})
    answer = asked.getresponse()
    return answer.status, answer.getheader("Location"), answer.read().decode()


def until(port, status):
    """The secondary's answer once it has this status, or after half a minute."""
    end = time.monotonic() + 30
    while (said := answer_at(port))[0] != status and time.monotonic() < end:
        time.sleep(0.5)
    return said


def network():
    """One network that only this namespace has, which carries multicast."""
    for words in (
        ("link", "add", "lan0", "type", "dummy"),
        ("address", "add", f"{ADDRESS}/24", "dev", "lan0"),
        ("link", "set", "lan0", "multicast", "on", "up"),
        ("route", "add", "224.0.0.0/4", "dev", "lan0"),
    ):
        subprocess.run(["ip", *words], check=True)
    # PR_CAP_AMBIENT, PR_CAP_AMBIENT_CLEAR_ALL: no later program has the right to change the network, and the
    # sandbox of `ragon`'s commands does not start with a right it does not expect.
    if ctypes.CDLL(None, use_errno=True).prctl(47, 4, 0, 0, 0):
        raise OSError(ctypes.get_errno(), "prctl")


def main(folder):
    network()
    ports = count(20000)
    claim = lambda: next(ports)  # noqa: E731 - as the fixture `claim`
    seen = {}
    with ExitStack() as stack:
        models = [stack.enter_context(StandInModel()) for _ in range(2)]
        primary = NamedNode(stack, folder / "primary", claim, models[0], users=["alice", "bob"])
        secondary = LiveNode(stack, folder / "secondary", claim, models[1], primary=primary)
        primary.computer().sign_in("alice")
        primary.python("-c", ADVERTISE)
        web, old = claim(), claim()

        def serve(node, port, words, *more):
            accounts = ("--accounts-port", str(node.accounts_port))
            page = node.computer().start("web", "serve", "--port", str(port), *accounts, *more)
            stack.callback(page.stop)
            page.wait_for(words)
            return page

        pages = serve(primary, web, "Ragon web server on", "--lan")
        advert = Advert(primary.id, primary.port, web)
        serve(secondary, old, "This node is not the primary")
        os.environ["ASK_PAGE_ARGUMENTS"] = json.dumps(
            [
                f"--host-resolver-rules=MAP {HOST} {ADDRESS}",
                f"--ignore-certificate-errors-spki-list={key_of(primary)}",
            ]
        )
        page = AskPage(stack)
        bookmark = f"http://127.0.0.1:{old}/"
        seen["primary"] = f"https://{HOST}:{web}/"

        seen["handed on"] = until(old, 307)
        if seen["handed on"][0] != 307:
            print(json.dumps(seen))
            return
        seen["first visit"] = page.do("open", url=bookmark)
        seen["signed in"] = page.do("signin", user="alice", password=PASSWORD)
        seen["me"] = page.do("me")["me"]
        seen["asked"] = page.do("ask", text="asked by way of the secondary", answers=1)

        pages.stop()
        primary.stop()
        advert.up = False
        seen["primary away"] = until(old, 503)
        seen["visit while away"] = page.do("open", url=bookmark)

        primary.start_accounts()
        primary.start_gate()
        serve(primary, web, "Ragon web server on", "--lan")
        advert.up = True
        seen["handed on again"] = until(old, 307)
        seen["visit after"] = page.do("open", url=bookmark)
        seen["me after"] = page.do("me")["me"]
        seen["asked after"] = page.do("ask", text="asked after the return", answers=1)
        seen["read"] = [
            [
                question
                for question in ("asked by way of the secondary", "asked after the return")
                if any(question in json.dumps(each["input"]) for each in model.requests)
            ]
            for model in models
        ]
    print(json.dumps(seen))


if __name__ == "__main__":
    os.umask(0o077)
    os.environ.setdefault("PLAYWRIGHT_BROWSERS_PATH", str(Path.home() / ".cache/ms-playwright"))
    os.environ.update(HOME=sys.argv[1], TMPDIR=sys.argv[1])
    main(Path(sys.argv[1]))
