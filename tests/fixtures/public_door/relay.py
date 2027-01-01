"""The rig's listeners that answer with a greeting, and the probes that ask whether a port answers.

relay.py serve PORT/tcp PORT/udp ...   answer every connection and every datagram with GREETING
relay.py probe ADDRESS PORT/KIND       print `open`, `refused` or `silent`
relay.py sweep ADDRESS                 try every port but 443/tcp, each once; nothing may answer

Only a reset, an ICMP refusal or the own firewall's word is `refused`. Any other error (no route, no
address) is a fault of the probe and ends it with a traceback.
"""

import contextlib
import socket
import sys
import threading
from socketserver import BaseRequestHandler, ThreadingTCPServer, ThreadingUDPServer

GREETING = b"ragon relay stand-in\n"
TIMEOUT_S = 3.0
REFUSALS = (ConnectionRefusedError, PermissionError)


class Stream(BaseRequestHandler):
    """One TCP connection: the greeting, then the end."""

    def handle(self) -> None:
        self.request.sendall(GREETING)


class Datagram(BaseRequestHandler):
    """One UDP datagram: the greeting back."""

    def handle(self) -> None:
        self.request[1].sendto(GREETING, self.client_address)


class StreamServer(ThreadingTCPServer):
    """On every address of both families."""

    address_family = socket.AF_INET6
    # It ends each connection first, so a restart would find its port still waiting.
    allow_reuse_address = True


class DatagramServer(ThreadingUDPServer):
    """On every address of both families."""

    address_family = socket.AF_INET6


def serve(ports: list[str]) -> None:
    """Listen on every port until the container ends."""
    for port, kind in (item.split("/") for item in ports):
        server = (
            StreamServer(("::", int(port)), Stream)
            if kind == "tcp"
            else DatagramServer(("::", int(port)), Datagram)
        )
        threading.Thread(target=server.serve_forever).start()
    sys.stdout.write("listening\n")
    sys.stdout.flush()


def line_to(address: str, kind: str) -> socket.socket:
    """A socket of the address's family."""
    family = socket.AF_INET6 if ":" in address else socket.AF_INET
    line = socket.socket(family, socket.SOCK_STREAM if kind == "tcp" else socket.SOCK_DGRAM)
    line.settimeout(TIMEOUT_S)
    return line


def probe(address: str, item: str) -> str:
    """Whether the stand-in answers at this address."""
    port, kind = item.split("/")
    with line_to(address, kind) as line:
        try:
            line.connect((address, int(port)))
            if kind == "udp":
                line.send(b"?")
            return "open" if line.recv(len(GREETING)) == GREETING else "silent"
        except TimeoutError:
            return "silent"
        except REFUSALS:
            return "refused"


def knock(address: str, port: int, kind: str) -> None:
    """One datagram or one connection to a port."""
    with line_to(address, kind) as line, contextlib.suppress(*REFUSALS):
        line.connect((address, port))
        if kind == "udp":
            line.send(b"?")


def sweep(address: str) -> str:
    """Send one packet to every port; the other end's recording says which of them arrived."""
    for port in range(1, 65536):
        knock(address, port, "udp")
        if port != 443:
            knock(address, port, "tcp")
    return "swept"


if __name__ == "__main__":
    if sys.argv[1] == "serve":
        serve(sys.argv[2:])
    else:
        sys.stdout.write({"probe": probe, "sweep": sweep}[sys.argv[1]](*sys.argv[2:]) + "\n")
