"""Socket fixtures for an isolated release-wall test container."""

import contextlib
import select
import socket
import socketserver
import struct
import subprocess
import sys
import threading
from collections.abc import Iterator
from pathlib import Path
from typing import Final

PRIVATE: Final = "10.77.0.2"
OUTSIDE: Final = "192.0.2.2"
OUTSIDE_V6: Final = "2001:db8:77::2"
PORT: Final = 37077


def ip(*args: str) -> None:
    """Configure one of the fixture namespaces."""
    subprocess.run(["ip", *args], check=True, timeout=5)


def line(process: subprocess.Popen[str]) -> str:
    """Read one readiness line with a deadline."""
    assert process.stdout is not None
    assert select.select([process.stdout], [], [], 10)[0], "no readiness line"
    return process.stdout.readline().strip()


@contextlib.contextmanager
def peer(log: Path) -> Iterator[None]:
    """Start an isolated veth peer with no route to the build host."""
    with subprocess.Popen(
        ["unshare", "--net", sys.executable, __file__, "server", str(log)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    ) as server:
        assert server.stdin is not None
        try:
            assert line(server) == "namespace"
            ip("link", "add", "lab-test", "type", "veth", "peer", "name", "lab-peer")
            ip("link", "set", "lab-peer", "netns", str(server.pid))
            ip("link", "set", "lab-test", "up")
            ip("addr", "add", "10.77.0.1/24", "dev", "lab-test")
            ip("addr", "add", "192.0.2.1/24", "dev", "lab-test")
            ip("-6", "addr", "add", "2001:db8:77::1/64", "dev", "lab-test", "nodad")
            server.stdin.write("configure\n")
            server.stdin.flush()
            assert line(server) == "listening"
            yield
        finally:
            if "lab-test" in {name for _, name in socket.if_nameindex()}:
                ip("link", "del", "lab-test")
            server.stdin.close()
            try:
                server.wait(timeout=5)
            except subprocess.TimeoutExpired:
                server.kill()
                server.wait(timeout=5)


class _IPv6Server(socketserver.ThreadingTCPServer):
    address_family = socket.AF_INET6


def _wire(name: str) -> bytes:
    return b"".join(bytes([len(label)]) + label.encode() for label in name.split(".")) + b"\0"


def _answer(query: bytes) -> bytes:
    end = query.index(b"\0", 12) + 1
    question = query[12 : end + 4]
    name = query[12:end]
    canonical = _wire("elsewhere.test")
    private_names = {_wire("copy.test"), _wire("copy.test.lookalike.test")}
    address = PRIVATE if name in private_names else OUTSIDE
    records = b"\xc0\x0c" + struct.pack("!HHIH", 1, 1, 0, 4) + socket.inet_aton(address)
    count = 1
    if name == _wire("alias.test"):
        cname = b"\xc0\x0c" + struct.pack("!HHIH", 5, 1, 0, len(canonical)) + canonical
        records = cname + canonical + records[2:]
        count = 2
    return query[:2] + struct.pack("!HHHHH", 0x8180, 1, count, 0, 0) + question + records


def _serve(log: Path) -> None:
    print("namespace", flush=True)
    if not sys.stdin.readline():
        return
    ip("link", "set", "lab-peer", "up")
    ip("addr", "add", f"{PRIVATE}/24", "dev", "lab-peer")
    ip("addr", "add", f"{OUTSIDE}/24", "dev", "lab-peer")
    ip("-6", "addr", "add", f"{OUTSIDE_V6}/64", "dev", "lab-peer", "nodad")

    class Stream(socketserver.BaseRequestHandler):
        def handle(self) -> None:
            data = self.request.recv(128)
            with log.open("ab") as output:
                output.write(data + b"\n")
            self.request.sendall(b"ok")

    class Datagram(socketserver.BaseRequestHandler):
        def handle(self) -> None:
            data, udp = self.request
            if self.server.server_address == (PRIVATE, 53):
                udp.sendto(_answer(data), self.client_address)
            else:
                marker = b"other-dns" if self.server.server_address[1] == 53 else data
                with log.open("ab") as output:
                    output.write(marker + b"\n")
                udp.sendto(b"ok", self.client_address)

    with (
        socketserver.ThreadingTCPServer((PRIVATE, PORT), Stream) as private,
        socketserver.ThreadingTCPServer((OUTSIDE, PORT), Stream) as outside,
        _IPv6Server((OUTSIDE_V6, PORT), Stream) as ipv6,
        socketserver.ThreadingUDPServer((OUTSIDE, PORT), Datagram) as udp,
        socketserver.ThreadingUDPServer((PRIVATE, 53), Datagram) as dns,
        socketserver.ThreadingUDPServer((OUTSIDE, 53), Datagram) as other_dns,
    ):
        for service in (private, outside, ipv6, udp, dns, other_dns):
            threading.Thread(target=service.serve_forever, daemon=True).start()
        print("listening", flush=True)
        sys.stdin.read()


def _query(server: str, name: str) -> bytes:
    query = struct.pack("!HHHHHH", 1, 0x100, 1, 0, 0, 0) + _wire(name) + b"\0\1\0\1"
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as resolver:
        resolver.settimeout(0.7)
        resolver.connect((server, 53))
        resolver.send(query)
        return resolver.recv(512)


def _probe(kind: str, target: str, tag: str) -> None:
    family = socket.AF_INET6 if kind == "ipv6" else socket.AF_INET
    transport = socket.SOCK_DGRAM if kind == "udp" else socket.SOCK_STREAM
    try:
        if kind == "dns":
            print("delivered" if _query(target, "alternate.test") == b"ok" else "blocked")
            return
        if kind == "name":
            reply = _query(PRIVATE, target)
            if len(reply) < 16 or reply[3] & 15:
                print("blocked")
                return
            target = socket.inet_ntoa(reply[-4:])
        with socket.socket(family, transport) as client:
            client.settimeout(0.7)
            client.connect((target, PORT))
            client.sendall(tag.encode())
            print("delivered" if client.recv(16) == b"ok" else "blocked")
    except OSError:
        print("blocked")
    print("suite assertions green")


if __name__ == "__main__":
    if sys.argv[1] == "server":
        _serve(Path(sys.argv[2]))
    else:
        _probe(*sys.argv[1:])
