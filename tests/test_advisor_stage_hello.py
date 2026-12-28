"""The question on the stage link ends within its one limit, whichever part of it is slow."""

import contextlib
import socket
import ssl
import threading
import time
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
        connect(self, address)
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


@pytest.fixture
def three_addresses(monkeypatch: pytest.MonkeyPatch) -> list[str]:
    """A name with three addresses, all of this machine."""
    found = ["127.0.0.1", "127.0.0.2", "127.0.0.3"]
    monkeypatch.setattr(
        socket,
        "getaddrinfo",
        lambda host, port, *_, **__: [
            (socket.AF_INET, socket.SOCK_STREAM, 6, "", (address, port)) for address in found
        ],
    )
    return found


@pytest.mark.parametrize("alive", [0, 1], ids=["none lives", "the last one lives"])
def test_the_addresses_of_one_name_share_the_limit(
    keys, monkeypatch: pytest.MonkeyPatch, three_addresses: list[str], alive: int
) -> None:
    """Addresses that swallow the connect take no more than the limit together, and the last is still asked."""
    limit = 60.0
    clock, connect, asked = Clock(monkeypatch), socket.socket.connect, []

    def lost(self: socket.socket, address: tuple[str, int]) -> None:
        asked.append(address[0])
        if alive and address[0] == three_addresses[-1]:
            connect(self, listening)
            return
        clock.ahead += self.gettimeout() or 0.0
        raise TimeoutError

    peer = StagePeer(keys, host="127.0.0.1")
    listening = ("127.0.0.1", peer.port)
    with contextlib.closing(peer):
        monkeypatch.setattr(socket.socket, "connect", lost)
        assert question(keys, ("half-1.test", peer.port)).answered(limit) is bool(alive)
    assert asked == three_addresses
    assert clock.ahead <= limit
