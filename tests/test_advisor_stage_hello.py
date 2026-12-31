"""The question on the stage link ends within its one limit, whichever part of it is slow."""

import contextlib
import math
import select
import selectors
import socket
import ssl
import sys
import threading
import time
from collections.abc import Iterator
from pathlib import Path
from types import SimpleNamespace

import pytest
from advisor_stage_peer import StagePeer, write_key

from dreamference.advisor import stage_hello
from dreamference.advisor.stage_hello import StageHello

UNFINISHED = b"\x16\x03\x03\x40\x00"  # a handshake record of 16 KiB begins


class Clock:
    """The module's clock: the real one, moved on by hand for what a phase is said to have taken."""

    def __init__(self, monkeypatch: pytest.MonkeyPatch) -> None:
        self.ahead = 0.0
        monkeypatch.setattr(stage_hello, "time", SimpleNamespace(monotonic=self.monotonic))

    def monotonic(self) -> float:
        return time.monotonic() + self.ahead


class PiecePeer(StagePeer):
    """Sends its reply one byte a TLS record, and lets `sent` go once for each whole reply."""

    def __init__(self, keys: SimpleNamespace) -> None:
        self.sent = threading.Semaphore(0)
        super().__init__(keys, host="127.0.0.1")

    def _answer(self, link: ssl.SSLSocket) -> None:
        super()._answer(Pieces(link))
        self.sent.release()
        link.recv(1)  # stays until the client goes, so that no byte is lost


class Pieces:
    """A link whose `sendall` sends single bytes."""

    def __init__(self, link: ssl.SSLSocket) -> None:
        self.recv = link.recv
        self._send = link.sendall

    def sendall(self, data: bytes) -> None:
        for at in range(len(data)):
            self._send(data[at : at + 1])


@pytest.fixture
def keys(tmp_path: Path) -> SimpleNamespace:
    """This box's link key, and the public key a peer gives it to pin."""
    write_key(tmp_path / "link.key")
    return SimpleNamespace(path=tmp_path / "link.key", peer="")


def question(keys: SimpleNamespace, address: tuple[str, int]) -> StageHello:
    peers = keys.path.with_name("link.peers")
    peers.write_text(keys.peer)
    return StageHello(address, keys.path, peers)


@pytest.mark.parametrize("drips", [False, True], ids=["silent", "in small pieces"])
def test_a_slow_connect_leaves_the_handshake_only_the_rest_of_the_limit(
    keys, monkeypatch: pytest.MonkeyPatch, drips: bool
) -> None:
    """The connect takes 7 s of 10 s. A handshake with a limit of its own would end at 17 s."""
    limit, slow = 10.0, 7.0
    clock, connect, over = Clock(monkeypatch), socket.socket.connect, threading.Event()
    reached: list[bytes] = []

    def slow_connect(self: socket.socket, address: tuple[str, int]) -> None:
        try:
            connect(self, address)
        finally:  # it goes on after the call when the socket does not block
            clock.ahead += slow

    def stall() -> None:
        link, _ = listener.accept()
        with link, contextlib.suppress(OSError):  # the client goes away in the middle
            reached.append(link.recv(1))
            piece = UNFINISHED
            while drips and not over.wait(0.02):
                link.sendall(piece)
                piece = b"\0"
            over.wait()

    with socket.create_server(("127.0.0.1", 0)) as listener:
        listener.settimeout(30)  # a client that never comes fails the test and does not hang it
        peer = threading.Thread(target=stall)
        peer.start()
        monkeypatch.setattr(socket.socket, "connect", slow_connect)
        began = clock.monotonic()
        answered = question(keys, listener.getsockname()).answered(limit)
        took = clock.monotonic() - began
        over.set()
        peer.join()
    assert (answered, reached) == (False, [b"\x16"])  # the handshake had begun
    assert took < slow + limit, "the handshake got the full limit again"


@pytest.mark.xfail(
    sys.platform == "win32", strict=True, raises=AssertionError,
    reason="bug #6594: the Windows stage client cannot load its temporary certificate",
)
def test_a_reply_in_small_pieces_does_not_go_on_after_the_limit(
    keys, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Each byte of a right reply arrives 0.25 of the limit after the one before it."""
    limit = 60.0
    clock, read, pieces = Clock(monkeypatch), ssl.SSLSocket.recv, []

    def slow_read(self: ssl.SSLSocket, size: int, flags: int = 0) -> bytes:
        if self.server_side:
            return read(self, size, flags)
        if not pieces:
            assert peer.sent.acquire(timeout=30)  # it is all here: only the clock can end this
        pieces.append(read(self, size, flags))
        clock.ahead += limit / 4
        return pieces[-1]

    peer = PiecePeer(keys)
    with contextlib.closing(peer):
        hello = question(keys, ("127.0.0.1", peer.port))
        assert hello.answered(limit), "the reply is right when it is in time"
        assert peer.sent.acquire(timeout=30)
        monkeypatch.setattr(ssl.SSLSocket, "recv", slow_read)
        assert not hello.answered(limit), "a reply that took many times the limit was taken"
    assert [len(piece) for piece in pieces] == [1] * 4


def test_the_question_is_sent_only_while_the_limit_lasts(
    keys, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The handshake used the limit up: the peer is asked nothing any more."""
    clock, shake = Clock(monkeypatch), ssl.SSLSocket.do_handshake
    sent: list[bytes] = []

    def slow_handshake(self: ssl.SSLSocket, block: bool = False) -> None:
        shake(self, block)
        if not self.server_side:
            clock.ahead += 60.0

    peer = StagePeer(keys, host="127.0.0.1")
    with contextlib.closing(peer):
        monkeypatch.setattr(ssl.SSLSocket, "do_handshake", slow_handshake)
        monkeypatch.setattr(ssl.SSLSocket, "sendall", lambda self, data: sent.append(data))
        assert not question(keys, ("127.0.0.1", peer.port)).answered(60.0)
    assert sent == []


class Wire:
    """Lets each address take or refuse a connect only at its time on the clock.

    `answers` gives an address the seconds until it answers, `math.inf` for one that never does, and
    whether it takes the connection. The sockets, their connections and refusals are real.
    """

    def __init__(
        self, monkeypatch: pytest.MonkeyPatch, clock: Clock, port: int, refusing: int
    ) -> None:
        self.answers: dict[str, tuple[float, bool]] = {}
        self.asked: list[str] = []
        self._clock = clock
        self._due: dict[int, tuple[float, int]] = {}
        self._connect = connect = socket.socket.connect
        wire = self

        def timed_connect(sock: socket.socket, address: tuple[str, int]) -> None:
            after, takes = wire.answers[address[0]]
            wire.asked.append(address[0])
            to, patience = port if takes else refusing, sock.gettimeout()
            assert patience is not None, "a connect without any limit"
            if patience == 0:
                wire._due[sock.fileno()] = (clock.monotonic() + after, to)
                raise BlockingIOError
            clock.ahead += min(after, patience)
            if after > patience:
                raise TimeoutError
            connect(sock, ("127.0.0.1", to))

        monkeypatch.setattr(socket.socket, "connect", timed_connect)
        monkeypatch.setattr(
            selectors.DefaultSelector,
            "select",
            lambda waiting, timeout: wire._select(waiting, timeout),
        )
        monkeypatch.setattr(socket, "getaddrinfo", self._look_up)

    def _look_up(self, _: str, port: int, **__: object) -> list[tuple]:
        return [
            (socket.AF_INET, socket.SOCK_STREAM, 6, "", (address, port)) for address in self.answers
        ]

    def _select(
        self, waiting: selectors.BaseSelector, timeout: float
    ) -> list[tuple[selectors.SelectorKey, int]]:
        """Moves the clock to the first answer, or by the whole timeout when none is due in it."""
        key = min(waiting.get_map().values(), key=lambda one: self._due[one.fd][0])
        due, to = self._due[key.fd]
        left = max(due - self._clock.monotonic(), 0.0)
        self._clock.ahead += min(left, timeout)
        if left > timeout:
            return []
        with contextlib.suppress(BlockingIOError):
            self._connect(key.fileobj, ("127.0.0.1", to))
        assert select.select([], [key.fd], [], 30)[1]
        return [(key, selectors.EVENT_WRITE)]


@pytest.fixture
def clock(monkeypatch: pytest.MonkeyPatch) -> Clock:
    return Clock(monkeypatch)


@pytest.fixture
def wire(keys, monkeypatch: pytest.MonkeyPatch, clock: Clock) -> Iterator[Wire]:
    """A name whose live addresses are a stage's; the others refuse or say nothing."""
    peer = StagePeer(keys, host="127.0.0.1")
    with contextlib.closing(peer), socket.socket() as refusing:
        refusing.bind(("127.0.0.1", 0))  # it does not listen
        yield Wire(monkeypatch, clock, peer.port, refusing.getsockname()[1])


SILENT = (math.inf, False)


@pytest.mark.parametrize("alive", [False, True], ids=["none lives", "the last one lives"])
def test_the_addresses_of_one_name_share_the_limit(
    keys, clock: Clock, wire: Wire, alive: bool
) -> None:
    """Addresses that swallow the connect take no more than the limit together, and the last is still asked."""
    limit = 60.0
    wire.answers = {"192.0.2.1": SILENT, "192.0.2.2": SILENT, "192.0.2.3": SILENT}
    if alive:
        wire.answers["192.0.2.3"] = (0.0, True)
    assert question(keys, ("half-1.test", 7611)).answered(limit) is alive
    assert wire.asked == list(wire.answers)
    assert clock.ahead <= limit


@pytest.mark.parametrize("first", [(3.0, False), SILENT], ids=["refuses", "is silent"])
def test_a_slow_live_address_is_not_given_up_while_the_exchange_fits_the_limit(
    keys, monkeypatch: pytest.MonkeyPatch, clock: Clock, wire: Wire, first: tuple[float, bool]
) -> None:
    """With a limit of 2 s: 0.1 s to the refusal, 1.05 s to connect, 0.2 s for the rest.

    All times are 30 times that, so that a busy machine does not use the limit up.
    """
    shake = ssl.SSLSocket.do_handshake

    def slow_handshake(self: ssl.SSLSocket, block: bool = False) -> None:
        shake(self, block)
        if not self.server_side:
            clock.ahead += 6.0

    monkeypatch.setattr(ssl.SSLSocket, "do_handshake", slow_handshake)
    wire.answers = {"192.0.2.1": first, "192.0.2.2": (31.5, True), "192.0.2.3": SILENT}
    assert question(keys, ("half-1.test", 7611)).answered(60.0)


def test_the_last_of_many_addresses_is_asked_while_there_is_time_for_its_answer(
    keys, wire: Wire
) -> None:
    wire.answers = {f"192.0.2.{at}": SILENT for at in range(130)}
    wire.answers["192.0.2.129"] = (5.0, True)
    assert question(keys, ("half-1.test", 7611)).answered(20.0)


class StalledLookUp:
    """A look-up of the system that answers only after `answers` is set.

    On the thread that asks the question nothing can cut it off, so there it moves the clock by the
    whole stall and returns.
    """

    stall = 60.0

    def __init__(self, clock: Clock) -> None:
        self.answers, self.started = threading.Event(), 0
        self._clock, self._asking = clock, threading.get_ident()

    def __call__(self, _: str, port: int, **__: object) -> list[tuple]:
        self.started += 1
        if threading.get_ident() == self._asking:
            self._clock.ahead += self.stall
        else:
            self.answers.wait(self.stall)
        return [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("127.0.0.1", port))]


@pytest.fixture
def stalled(monkeypatch: pytest.MonkeyPatch, clock: Clock) -> Iterator[StalledLookUp]:
    look_up = StalledLookUp(clock)
    monkeypatch.setattr(socket, "getaddrinfo", look_up)
    yield look_up
    look_up.answers.set()


def test_a_look_up_that_stalls_does_not_outlast_the_limit(
    keys, clock: Clock, stalled: StalledLookUp
) -> None:
    limit, slack = 1.0, 2.0
    began = clock.monotonic()
    assert not question(keys, ("stalled.test", 7611)).answered(limit)
    assert clock.monotonic() - began < limit + slack
    assert stalled.started == 1


def test_questions_during_a_stalled_look_up_start_no_further_one(
    keys, stalled: StalledLookUp
) -> None:
    """Also those of another front or status: each of them makes its own `StageHello`."""
    peer = StagePeer(keys, host="127.0.0.1")
    with contextlib.closing(peer):
        address = ("half-1.test", peer.port)
        assert [question(keys, address).answered(0.05) for _ in range(3)] == [False] * 3
        assert stalled.started == 1
        stalled.answers.set()
        assert question(keys, address).answered(60.0), "the name is known again"
        before = stalled.started
        assert question(keys, address).answered(60.0)
        assert stalled.started == before + 1, "an address that was looked up earlier was taken"
