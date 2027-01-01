"""Reads a name's CAA records from every name server of its domain.

The node's own resolver only says which servers those are; each is then asked itself, so an answer
that is kept somewhere, or a server that was not changed yet, is not missed. Everything goes over TCP
with the standard library. Whatever cannot be read raises: it never counts as "no record".
"""

import secrets
import socket
import struct
import time
from collections.abc import Callable
from pathlib import Path
from typing import Final

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_caa import ALIAS, CaaRecord
from dreamference.remote.remote_public_web_dns_answer import DnsAnswer

RESOLV_CONF: Final[Path] = Path("/etc/resolv.conf")
RESOLVER: Final[str] = "nameserver"
TIMEOUT_S: Final[float] = 5.0
DNS_PORT: Final[int] = 53
TYPE_NS: Final[int] = 2
TYPE_CNAME: Final[int] = 5
TYPE_CAA: Final[int] = 257
CLASS_IN: Final[int] = 1
RESPONSE: Final[int] = 0x8000
AUTHORITATIVE: Final[int] = 0x0400
TRUNCATED: Final[int] = 0x0200
OPCODE: Final[int] = 0x7800
RECURSION_DESIRED: Final[int] = 0x0100
NO_ERROR: Final[int] = 0
NO_SUCH_NAME: Final[int] = 3
POINTER: Final[int] = 0xC0
DOT: Final[bytes] = b"."
MAX_NAME: Final[int] = 255
MAX_SERVERS: Final[int] = 16
MAX_ADDRESSES: Final[int] = 4


def system_resolvers() -> list[str]:
    """The resolvers of this node, from `/etc/resolv.conf`."""
    lines = RESOLV_CONF.read_text(encoding="utf-8", errors="replace").splitlines()
    found = [words[1] for line in lines if len(words := line.split()) > 1 and words[0] == RESOLVER]
    return found[:MAX_ADDRESSES]


def system_addresses(host: str) -> list[str]:
    """The addresses of a name server."""
    found = socket.getaddrinfo(host, DNS_PORT, type=socket.SOCK_STREAM)
    return list(dict.fromkeys(str(entry[4][0]) for entry in found))[:MAX_ADDRESSES]


def _name(message: bytes, at: int) -> tuple[str, int]:
    """The name at `at` and the offset after it; a pointer may only lead further back."""
    labels: list[str] = []
    after = None
    limit = at
    while (length := message[at]) != 0:
        if length & POINTER == POINTER:
            after = at + 2 if after is None else after
            at = struct.unpack_from(">H", message, at)[0] & 0x3FFF
            if at >= limit:
                raise ValueError("a name that points forward")
            limit = at
            continue
        label = message[at + 1 : at + 1 + length]
        if length & POINTER or len(label) != length or DOT in label:
            raise ValueError("a label that is not one")
        labels.append(label.decode("latin-1").lower())
        if sum(map(len, labels)) + len(labels) > MAX_NAME:
            raise ValueError("a name that is too long")
        at += 1 + length
    return ".".join(labels), at + 1 if after is None else after


def _server(answer: DnsAnswer) -> str:
    """The name server of an NS record, whose name fills the record exactly."""
    server, after = _name(answer.message, answer.start)
    if after != answer.end:
        raise ValueError("a name server's name that does not fit its record")
    return server


def _caa(answer: DnsAnswer) -> CaaRecord:
    data = answer.message[answer.start : answer.end]
    flags, length = data[0], data[1]
    tag, value = data[2 : 2 + length], data[2 + length :]
    if not length or len(tag) != length:
        raise ValueError("a CAA record without a tag")
    return CaaRecord(flags, tag.decode("latin-1"), value.decode("latin-1"))


class PublicWebDns:
    """The questions, on resolvers and sockets the tests replace."""

    def __init__(
        self,
        resolvers: Callable[[], list[str]] = system_resolvers,
        addresses: Callable[[str], list[str]] = system_addresses,
        port: int = DNS_PORT,
        timeout: float = TIMEOUT_S,
    ) -> None:
        """Takes the node's resolvers and port 53 when none are given."""
        self.resolvers = resolvers
        self.addresses = addresses
        self.port = port
        self.timeout = timeout

    def caa(self, name: str) -> list[list[CaaRecord]]:
        """The CAA records at `name`, one list for each name server of its domain.

        Args:
            name: The public name.

        Returns:
            list[list[CaaRecord]]: What each server holds; an empty list when it holds none,
            and one record with the tag `ALIAS` when the name is a CNAME.

        Raises:
            PublicRouteError: A server cannot be read.
        """
        name = name.lower()
        try:
            return [self._held(server, name) for server in self._servers(name)]
        except (OSError, ValueError, IndexError, struct.error) as error:
            raise PublicRouteError(
                f"the CAA records of {name} cannot be read from its name servers: {error}"
            ) from error

    def _held(self, server: str, name: str) -> list[CaaRecord]:
        answers = self._ask(self.addresses(server), name, TYPE_CAA, authoritative=True)
        mine = [answer for answer in answers if answer.owner == name]
        if any(answer.kind == TYPE_CNAME for answer in mine):
            return [CaaRecord(0, ALIAS, "")]
        return [_caa(answer) for answer in mine if answer.kind == TYPE_CAA]

    def _servers(self, name: str) -> list[str]:
        """The name servers of the closest domain above or at `name` that has any."""
        labels = name.split(".")
        resolvers = self.resolvers()
        for first in range(len(labels) - 1):
            domain = ".".join(labels[first:])
            answers = self._ask(resolvers, domain, TYPE_NS, authoritative=False)
            servers = {
                _server(answer)
                for answer in answers
                if answer.owner == domain and answer.kind == TYPE_NS
            }
            if len(servers) > MAX_SERVERS:
                raise ValueError(f"{domain} names too many name servers")
            if servers:
                return sorted(servers)
        raise ValueError("no name server is known for its domain")

    def _ask(
        self, addresses: list[str], name: str, kind: int, *, authoritative: bool
    ) -> list[DnsAnswer]:
        """The answer of the first of a server's addresses that gives a usable one."""
        failure: Exception = OSError("no address to ask")
        for address in addresses:
            try:
                return self._exchange(address, name, kind, authoritative=authoritative)
            except (OSError, ValueError, IndexError, struct.error) as error:
                failure = error
        raise failure

    def _exchange(
        self, address: str, name: str, kind: int, *, authoritative: bool
    ) -> list[DnsAnswer]:
        ident = secrets.randbelow(1 << 16)
        flags = 0 if authoritative else RECURSION_DESIRED
        labels = [label.encode("ascii") for label in name.split(".")]
        asked = b"".join(bytes([len(label)]) + label for label in labels) + b"\0"
        query = struct.pack(">6H", ident, flags, 1, 0, 0, 0) + asked
        query += struct.pack(">2H", kind, CLASS_IN)
        deadline = time.monotonic() + self.timeout
        with socket.create_connection((address, self.port), timeout=self.timeout) as stream:
            stream.sendall(struct.pack(">H", len(query)) + query)
            size = struct.unpack(">H", self._exactly(stream, 2, deadline))[0]
            message = self._exactly(stream, size, deadline)
        return self._answers(message, ident, (name, kind), authoritative=authoritative)

    @staticmethod
    def _exactly(stream: socket.socket, size: int, deadline: float) -> bytes:
        data = b""
        while len(data) < size:
            left = deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError("the name server took too long")
            stream.settimeout(left)
            part = stream.recv(size - len(data))
            if not part:
                raise OSError("the name server ended its answer early")
            data += part
        return data

    @staticmethod
    def _answers(
        message: bytes, ident: int, question: tuple[str, int], *, authoritative: bool
    ) -> list[DnsAnswer]:
        got, flags, questions, count, *others = struct.unpack_from(">6H", message)
        code = flags & 0x000F
        name, at = _name(message, 12)
        kind, family = struct.unpack_from(">2H", message, at)
        if (got, questions, name, kind, family) != (ident, 1, *question, CLASS_IN):
            raise ValueError("an answer to another question")
        if (
            not flags & RESPONSE
            or flags & (OPCODE | TRUNCATED)
            or code not in (NO_ERROR, NO_SUCH_NAME)
        ):
            raise ValueError(f"the name server refused the question (code {code})")
        if authoritative and not flags & AUTHORITATIVE:
            raise ValueError("the name server does not answer for this domain")
        at += 4
        answers = []
        for index in range(count + sum(others)):
            owner, at = _name(message, at)
            kind, family, _ttl, size = struct.unpack_from(">2HIH", message, at)
            at += 10
            if at + size > len(message):
                raise ValueError("a record that is cut off")
            if index < count and family == CLASS_IN:
                answers.append(DnsAnswer(owner, kind, message, at, at + size))
            at += size
        if at != len(message):
            raise ValueError("bytes after the last record")
        if code == NO_SUCH_NAME and any(answer.kind != TYPE_CNAME for answer in answers):
            raise ValueError("records of a name that does not exist")
        return answers


__all__ = ["PublicWebDns"]
