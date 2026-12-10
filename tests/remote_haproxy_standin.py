"""A stand-in haproxy for the relay box's configuration (no haproxy, no network, no sockets).

It reads the generated configuration, knows only the directives that configuration uses (any other
line raises, so a change to the generator that the stand-in does not understand fails the tests
instead of passing unseen) and answers the one question the box answers: where does a connection
that arrives on a port with these first bytes go, and what does the box write in front of it.
"""

import contextlib
import ssl
from dataclasses import dataclass, field

from dreamference.remote import RemotePublicRoute

_KNOWN_SECTIONS = {"global", "defaults", "frontend", "backend"}
_IGNORED = (
    "log ", "maxconn", "user ", "group ", "mode tcp", "option tcplog", "no log", "timeout ",
    "tcp-request inspect-delay", "tcp-request content accept if { req.ssl_hello_type 1 }",
)  # fmt: skip


@dataclass
class Frontend:
    port: int = 0
    rules: list[tuple[str, str]] = field(default_factory=list)  # (backend, sni or "")
    default: str = ""
    hello_only: bool = False
    # The per-source cap: the table, the tracking rule and the reject threshold (None = no cap).
    stick_table: bool = False
    table_name: str = ""  # the backend whose table the frontend tracks
    tracks_src: bool = False
    max_per_source: int | None = None
    rate_table: bool = False
    max_rate_per_source: int | None = None


@dataclass
class Backend:
    server: str = ""
    proxy_v2: bool = False
    reject: bool = False
    table_store: list[str] = field(default_factory=list)  # a stick-table held by this backend


@dataclass
class Decision:
    action: str  # "forward" or "refuse"
    server: str = ""
    prefix: bytes = b""


def client_hello(server_name: str | None) -> bytes:
    """A real TLS ClientHello from the standard library, with or without a server name."""
    incoming, outgoing = ssl.MemoryBIO(), ssl.MemoryBIO()
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.check_hostname = False
    context.verify_mode = ssl.CERT_NONE
    tls = context.wrap_bio(incoming, outgoing, server_hostname=server_name)
    with contextlib.suppress(ssl.SSLWantReadError):
        tls.do_handshake()
    return outgoing.read()


def server_name_of(hello: bytes) -> str | None:
    """The SNI of a ClientHello, or None when it is not one, is cut short or has no name."""
    try:
        if hello[0] != 0x16 or hello[5] != 0x01:  # handshake record, client hello
            return None
        pos = 9 + 2 + 32  # record header, handshake header, version, random
        pos += 1 + hello[pos]  # session id
        pos += 2 + int.from_bytes(hello[pos : pos + 2], "big")  # cipher suites
        pos += 1 + hello[pos]  # compression
        end = pos + 2 + int.from_bytes(hello[pos : pos + 2], "big")
        pos += 2
        while pos + 4 <= end:
            kind = int.from_bytes(hello[pos : pos + 2], "big")
            size = int.from_bytes(hello[pos + 2 : pos + 4], "big")
            if kind == 0:
                length = int.from_bytes(hello[pos + 7 : pos + 9], "big")
                return hello[pos + 9 : pos + 9 + length].decode("ascii")
            pos += 4 + size
    except (IndexError, UnicodeDecodeError):
        return None
    return None


class StandInHaproxy:
    def __init__(self, config: str):
        self.frontends: dict[str, Frontend] = {}
        self.backends: dict[str, Backend] = {}
        section: Frontend | Backend | None = None
        for raw in config.splitlines():
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            words = line.split()
            if not raw.startswith(" "):
                if words[0] not in _KNOWN_SECTIONS:
                    raise ValueError(f"unknown section: {line}")
                if words[0] == "frontend":
                    section = self.frontends.setdefault(words[1], Frontend())
                elif words[0] == "backend":
                    section = self.backends.setdefault(words[1], Backend())
                else:
                    section = None
                continue
            if section is None or line.startswith(_IGNORED):
                if section is None and not line.startswith(_IGNORED):
                    raise ValueError(f"unknown global line: {line}")
                continue
            self._line(section, line, words)

    @staticmethod
    def _line(section, line, words):
        if isinstance(section, Frontend):
            StandInHaproxy._frontend_line(section, line, words)
        elif words[:2] == ["stick-table", "type"]:
            section.table_store = words[words.index("store") + 1].split(",") if "store" in words else []
        elif words[0] == "server":
            section.server = words[2]
            extra = words[3:]
            if extra not in ([], ["send-proxy-v2"]):
                raise ValueError(f"unknown server option: {line}")
            section.proxy_v2 = extra == ["send-proxy-v2"]
        elif line == "tcp-request content reject":
            section.reject = True
        else:
            raise ValueError(f"unknown backend line: {line}")

    @staticmethod
    def _frontend_line(section, line, words):
        if words[0] == "bind":
            section.port = int(words[1].removeprefix(":"))
        elif words[:2] == ["use_backend", words[1]] and words[2:4] == ["if", "{"]:
            assert words[4:6] == ["req.ssl_sni", "-i"] and words[7] == "}", line
            section.rules.append((words[1], words[6]))
        elif words[0] == "default_backend":
            section.default = words[1]
        elif words[:4] == ["tcp-request", "connection", "track-sc0", "src"]:
            assert words[4:5] in ([], ["table"]) and len(words) in (4, 6), line
            section.tracks_src = True
            section.table_name = words[5] if len(words) == 6 else ""
        elif words[:5] == ["tcp-request", "connection", "reject", "if", "{"] and words[5:6] == [
            "sc0_conn_cur"
        ]:
            assert words[6] == "ge" and words[8] == "}", line
            section.max_per_source = int(words[7])
        elif words[:5] == ["tcp-request", "connection", "reject", "if", "{"] and words[5:6] == [
            "sc0_conn_rate"
        ]:
            assert words[6] == "gt" and words[8] == "}", line
            section.max_rate_per_source = int(words[7])
        else:
            raise ValueError(f"unknown frontend line: {line}")

    def table_of(self, frontend: Frontend) -> Backend | None:
        """The table the frontend tracks (a backend's own), or None when it has none of its own."""
        return self.backends.get(frontend.table_name)

    def route(
        self, port: int, first: bytes, client=("203.0.113.9", 51000), dest=("198.51.100.1", None)
    ):
        frontend = next(f for f in self.frontends.values() if f.port == port)
        name = server_name_of(first)
        target = frontend.default
        if any(sni for _, sni in frontend.rules):  # a TLS port: only a hello with a name is routed
            for backend, sni in frontend.rules:
                if name is not None and name.lower() == sni.lower():
                    target = backend
                    break
        backend = self.backends[target]
        if backend.reject or not backend.server:
            return Decision("refuse")
        prefix = (
            RemotePublicRoute.proxy_v2(client, (dest[0], dest[1] or port))
            if backend.proxy_v2
            else b""
        )
        return Decision("forward", backend.server, prefix)
