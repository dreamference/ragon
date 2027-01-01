"""The CAA reader of the public page (#7188), against name servers that listen on this machine."""

import contextlib
import socketserver
import struct
import threading
from collections.abc import Callable, Iterator

import pytest

from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_caa import ALIAS, CaaRecord, wanted
from dreamference.remote.remote_public_web_dns import PublicWebDns

NAME = "chat.node.example.test"
DOMAIN = "node.example.test"
LOOPBACK = ".".join(["127", "0", "0", "1"])
RIGHT = wanted("https://ca.test/acct/1")
ANSWER, AUTHORITY = 0x8180, 0x8400
NS, CNAME, CAA = 2, 5, 257


def packed(name: str) -> bytes:
    return b"".join(bytes([len(part)]) + part.encode() for part in name.split(".")) + b"\0"


def caa(record: CaaRecord) -> tuple[int, bytes]:
    tag = record.tag.encode()
    return CAA, bytes([record.flags, len(tag)]) + tag + record.value.encode()


class NameServer(socketserver.BaseRequestHandler):
    """Answers by question; a zone of another name server is asked through the same port."""

    def handle(self) -> None:
        raw = self.request.recv(4096)
        size = struct.unpack(">H", raw[:2])[0]
        query = raw[2 : 2 + size]
        labels, at = [], 12
        while query[at]:
            labels.append(query[at + 1 : at + 1 + query[at]].decode())
            at += 1 + query[at]
        kind = struct.unpack(">H", query[at + 1 : at + 3])[0]
        reply = self.server.answer(query, ".".join(labels), kind)
        self.request.sendall(struct.pack(">H", len(reply)) + reply)


def reply(query: bytes, flags: int, records: list[tuple[int, bytes]]) -> bytes:
    """The question again, then `records` at the asked name (a pointer to it)."""
    end = query.index(b"\0", 12) + 5
    message = query[:2] + struct.pack(">5H", flags, 1, len(records), 0, 0) + query[12:end]
    for kind, data in records:
        message += b"\xc0\x0c" + struct.pack(">2HIH", kind, 1, 60, len(data)) + data
    return message


@contextlib.contextmanager
def serving(answer: Callable[[bytes, str, int], bytes]) -> Iterator[PublicWebDns]:
    with socketserver.ThreadingTCPServer((LOOPBACK, 0), NameServer) as server:
        server.daemon_threads = True
        server.answer = answer
        thread = threading.Thread(target=server.serve_forever, args=(0.05,), daemon=True)
        thread.start()
        try:
            yield PublicWebDns(
                lambda: [LOOPBACK], lambda host: [LOOPBACK], server.server_address[1], timeout=2
            )
        finally:
            server.shutdown()
            thread.join()


def zone(records: list[tuple[int, bytes]], flags: int = AUTHORITY, servers: int = 2):
    """A resolver that knows `DOMAIN`'s name servers, which all hold `records`."""

    def answer(query: bytes, name: str, kind: int) -> bytes:
        if kind == NS:
            names = [(NS, packed(f"ns{at}.{DOMAIN}")) for at in range(servers)]
            return reply(query, ANSWER, names if name == DOMAIN else [])
        assert (name, kind) == (NAME, CAA)
        return reply(query, flags, records)

    return answer


def test_every_name_server_of_the_closest_domain_is_asked() -> None:
    with serving(zone([caa(record) for record in RIGHT], servers=3)) as dns:
        assert dns.caa(NAME) == [RIGHT] * 3


def test_a_name_server_with_an_older_answer_is_told_apart() -> None:
    answers = iter([RIGHT, []])
    resolver = zone([])

    def answer(query: bytes, name: str, kind: int) -> bytes:
        if kind == NS:
            return resolver(query, name, kind)
        return reply(query, AUTHORITY, [caa(record) for record in next(answers)])

    with serving(answer) as dns:
        assert dns.caa(NAME) == [RIGHT, []]


@pytest.mark.parametrize("flags", [AUTHORITY, AUTHORITY | 3])
def test_no_record_and_no_such_name_are_an_empty_answer(flags: int) -> None:
    with serving(zone([], flags, servers=1)) as dns:
        assert dns.caa(NAME) == [[]]


@pytest.mark.parametrize("flags", [AUTHORITY, AUTHORITY | 3])
def test_an_alias_is_named_as_one(flags: int) -> None:
    """Also when the name it leads to does not exist (RFC 6604)."""
    with serving(zone([(CNAME, packed("box.example.test"))], flags, servers=1)) as dns:
        assert [record.tag for record in dns.caa(NAME)[0]] == [ALIAS]


def _cut(query: bytes, name: str, kind: int) -> bytes:
    return zone([caa(RIGHT[0])])(query, name, kind)[:-4]


def _loop(query: bytes, name: str, kind: int) -> bytes:
    if kind == NS:
        return zone([])(query, name, kind)
    at = len(reply(query, AUTHORITY, []))
    return (
        reply(query, AUTHORITY, [])[:6]
        + b"\0\1"
        + reply(query, AUTHORITY, [])[8:]
        + (struct.pack(">H", 0xC000 | at) + struct.pack(">2HIH", CAA, 1, 60, 0))
    )


@pytest.mark.parametrize(
    "answer",
    [
        zone([], AUTHORITY | 2),  # the server failed
        zone([], ANSWER),  # not a server of this domain
        zone([], AUTHORITY | 0x0200),  # cut short
        zone([(CAA, b"\0\x40issue")]),  # a tag longer than the record
        zone([], servers=0),  # nobody serves the domain
        zone([], servers=17),
        _cut,
        _loop,
        lambda query, name, kind: b"\0\0" + reply(query, AUTHORITY, [])[2:] + b"",
        lambda query, name, kind: b"",
    ],
)
def test_an_answer_that_cannot_be_used_is_never_no_record(answer) -> None:
    with serving(answer) as dns, pytest.raises(PublicRouteError, match="cannot be read"):
        dns.caa(NAME)


HOLDS_BOTH = zone([caa(record) for record in RIGHT], servers=1)


def _counted(at: int) -> Callable[[bytes, str, int], bytes]:
    """Both records, and a section (its count lies at `at`) that is announced but not there."""

    def answer(query: bytes, name: str, kind: int) -> bytes:
        whole = HOLDS_BOTH(query, name, kind)
        return whole if kind == NS else whole[:at] + b"\0\1" + whole[at + 2 :]

    return answer


def _one_label(query: bytes, name: str, kind: int) -> bytes:
    """Both records for a name whose first label is `chat.node`, with the dot inside."""
    whole = HOLDS_BOTH(query, name, kind)
    return whole if kind == NS else whole.replace(b"\4chat\4node", b"\x09chat.node", 1)


def _name_servers(*data: bytes) -> Callable[[bytes, str, int], bytes]:
    def answer(query: bytes, name: str, kind: int) -> bytes:
        if kind == NS and name == DOMAIN:
            return reply(query, ANSWER, [(NS, one) for one in data])
        return HOLDS_BOTH(query, name, kind)

    return answer


# Each of them carries both right records, and none is an answer to go by.
UNSOUND = {
    "no such name, with records": zone([caa(record) for record in RIGHT], AUTHORITY | 3),
    "not a query's answer": zone([caa(record) for record in RIGHT], AUTHORITY | 0x2000),
    "no authority section": _counted(8),
    "no additional section": _counted(10),
    "bytes after the end": lambda query, name, kind: HOLDS_BOTH(query, name, kind) + b"\0",
    "a dot inside a label": _one_label,
    "a name server's name past its record": _name_servers(b"\3ns0", packed(f"ns1.{DOMAIN}")),
    "a name server's name short of its record": _name_servers(packed(f"ns0.{DOMAIN}") + b"\0"),
}


@pytest.mark.xfail(strict=True, reason="bug #7188: an unsound answer counts as the records")
@pytest.mark.parametrize("answer", UNSOUND.values(), ids=UNSOUND.keys())
def test_an_unsound_answer_with_the_right_records_is_refused(answer) -> None:
    with serving(answer) as dns, pytest.raises(PublicRouteError, match="cannot be read"):
        dns.caa(NAME)
