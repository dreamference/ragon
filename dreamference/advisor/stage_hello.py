"""Asks the peer's stage for a reply over the stage link's own protocol (mutual TLS 1.3, `GLMS` frames)."""

import contextlib
import datetime
import json
import secrets
import selectors
import socket
import ssl
import struct
import tempfile
import threading
import time
from collections import deque
from concurrent.futures import Future
from pathlib import Path
from typing import Any, ClassVar, Final

from cryptography import x509
from cryptography.exceptions import UnsupportedAlgorithm
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey, Ed25519PublicKey
from cryptography.x509.oid import NameOID

# magic, version, kind, flags, session, epoch, sequence, step, rows, payload bytes
HEADER: Final[struct.Struct] = struct.Struct("<IHHIIIIQII")
MAGIC: Final[int] = 0x534D4C47  # "GLMS"
VERSION: Final[int] = 1
HELLO: Final[int] = 1
ERROR: Final[int] = 22
VERSION_MISMATCH: Final[bytes] = (3).to_bytes(4, "little")  # how an ERROR of that kind starts
EPOCH: Final[int] = 1  # any number but 0; the stage's reply repeats it
MAX_REPLY: Final[int] = 16 * 1024
HEAD_START_S: Final[float] = 0.25  # what an address gets before the next one is asked beside it
CERT_FROM: Final[datetime.datetime] = datetime.datetime(2020, 1, 1, tzinfo=datetime.UTC)
CERT_UNTIL: Final[datetime.datetime] = datetime.datetime(2120, 1, 1, tzinfo=datetime.UTC)
# No stage has rows or fragments of 0 bytes, so a stage always refuses this HELLO and says so. It must:
# a stage that accepts a HELLO drops the connection it has, and with it the answer being computed.
IDENTITY: Final[dict[str, str | int]] = {
    "build": "ragon-advisor-status",
    "manifest": "",
    "row_bytes": 0,
    "stage": 0,
    "stages": 0,
    "fragment_bytes": 0,
    "max_message": 0,
    "window": 0,
}


class StageHello:
    """One question to a listening stage: do you hold the pinned key and speak the stage link?"""

    # The look-ups under way in this process, one an address at most.
    _looking: ClassVar[dict[tuple[str, int], Future[list[Any]]]] = {}
    _looking_lock: ClassVar[threading.Lock] = threading.Lock()

    def __init__(self, address: tuple[str, int], key: Path, peers: Path) -> None:
        """Binds the stage's address, this box's link key and the file of the keys it pins."""
        self.address = address
        self._key = key
        self._peers = peers
        self._context: ssl.SSLContext | None = None

    @staticmethod
    def certificate(key: Ed25519PrivateKey) -> x509.Certificate:
        """The self-signed certificate that carries `key`; the stages look at nothing but the key."""
        name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "ragon-stage")])
        return (
            x509.CertificateBuilder()
            .subject_name(name)
            .issuer_name(name)
            .public_key(key.public_key())
            .serial_number(1)
            .not_valid_before(CERT_FROM)
            .not_valid_after(CERT_UNTIL)
            .sign(key, None)
        )

    def _tls(self) -> ssl.SSLContext:
        """The client side with this box's key; made once, as the key never changes under a running front."""
        if self._context is None:
            key = serialization.load_ssh_private_key(self._key.read_bytes(), None)
            if not isinstance(key, Ed25519PrivateKey):
                raise ValueError("the link key is not an Ed25519 key")
            password = secrets.token_bytes(32)
            pem = self.certificate(key).public_bytes(serialization.Encoding.PEM)
            pem += key.private_bytes(
                serialization.Encoding.PEM,
                serialization.PrivateFormat.PKCS8,
                serialization.BestAvailableEncryption(password),
            )
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
            context.minimum_version = ssl.TLSVersion.TLSv1_3
            context.check_hostname = False
            context.verify_mode = ssl.CERT_NONE  # `_pinned` compares the key; there is no CA
            # Close the encrypted, owner-only PEM before OpenSSL opens it, as Windows requires.
            with tempfile.TemporaryDirectory(dir=self._key.parent, prefix=".hello-") as scratch:
                with tempfile.NamedTemporaryFile(dir=scratch, delete=False) as handle:
                    handle.write(pem)
                context.load_cert_chain(handle.name, password=password)
            self._context = context
        return self._context

    def _pinned(self, link: ssl.SSLSocket) -> bool:
        """Whether the peer proved a key this box pins."""
        found = x509.load_der_x509_certificate(link.getpeercert(binary_form=True) or b"")
        proved = found.public_key()
        return isinstance(proved, Ed25519PublicKey) and any(
            serialization.load_ssh_public_key(line.encode()) == proved
            for line in self._peers.read_text(encoding="utf-8").splitlines()
            if line.strip()
        )

    @staticmethod
    def _left(deadline: float) -> float:
        """The seconds until `deadline`; every step takes its timeout from here, so none starts after it."""
        left = deadline - time.monotonic()
        if left <= 0:
            raise TimeoutError("the stage took longer than the limit")
        return left

    @classmethod
    def _resolve(cls, address: tuple[str, int], found: Future[list[Any]]) -> None:
        """Gives `found` what the system knows of `address`, or its error."""
        entries: list[Any] = []
        failed: Exception | None = None
        try:
            entries = socket.getaddrinfo(*address, type=socket.SOCK_STREAM)
        except (OSError, ValueError) as error:  # a name that cannot be encoded is a ValueError
            failed = error
        finally:
            with cls._looking_lock:
                del cls._looking[address]
        if failed is None:
            found.set_result(entries)
        else:
            found.set_exception(failed)

    def _look_up(self, deadline: float) -> list[Any]:
        """The addresses of the stage, as `getaddrinfo` gives them.

        The system's call takes no timeout, so it runs on a thread that is left behind at the deadline.
        Whoever asks for the same address meanwhile waits for that call and starts no other.
        """
        with self._looking_lock:
            found = self._looking.get(self.address)
            if found is None:
                found = Future()
                # A daemon: a look-up that hangs must not keep the program from its end.
                threading.Thread(
                    target=self._resolve,
                    args=(self.address, found),
                    name="stage-look-up",
                    daemon=True,
                ).start()
                self._looking[self.address] = found
        return found.result(self._left(deadline))

    @staticmethod
    def _ask(entry: Any, asked: selectors.BaseSelector, opened: contextlib.ExitStack) -> bool:  # noqa: ANN401
        """Begins a connection to one address and adds it to `asked`; False when it fails at once."""
        family, kind, protocol, _, address = entry
        with contextlib.suppress(OSError):
            raw = opened.enter_context(socket.socket(family, kind, protocol))
            raw.setblocking(False)
            with contextlib.suppress(BlockingIOError):  # the connection goes on after the call
                raw.connect(address)
            asked.register(raw, selectors.EVENT_WRITE, raw)
            return True
        return False

    @staticmethod
    def _taken(asked: selectors.BaseSelector, wait: float) -> socket.socket | None:
        """The connection an address took within `wait`; the addresses that refused leave `asked`."""
        for key, _ in asked.select(wait):
            raw: socket.socket = key.data
            asked.unregister(raw)
            if raw.getsockopt(socket.SOL_SOCKET, socket.SO_ERROR) == 0:
                # `_connect` closes all it opened: this connection moves to an object of its own.
                return socket.socket(raw.family, raw.type, raw.proto, raw.detach())
        return None

    def _connect(self, deadline: float) -> socket.socket:
        """The first connection that an address of the stage takes.

        The addresses are asked in their order. The next one is asked as soon as one fails, or beside
        those that have not answered after a short head start. So a dead address does not hold up the
        others, and a slow one has until the deadline. All are asked in the first half of the time.
        """
        to_ask = deque(self._look_up(deadline))
        head_start = min(HEAD_START_S, self._left(deadline) / 2 / max(len(to_ask), 1))
        with selectors.DefaultSelector() as asked, contextlib.ExitStack() as opened:
            while to_ask or asked.get_map():
                if to_ask and not self._ask(to_ask.popleft(), asked, opened):
                    continue
                left = self._left(deadline)
                raw = self._taken(asked, min(head_start, left) if to_ask else left)
                if raw is not None:
                    return raw
        raise ConnectionError("no address of the stage takes a connection")

    def _read(self, link: ssl.SSLSocket, size: int, deadline: float) -> bytes:
        data = b""
        while len(data) < size:
            link.settimeout(self._left(deadline))
            chunk = link.recv(size - len(data))
            if not chunk:
                raise ConnectionError("the stage closed the link before its reply")
            data += chunk
        return data

    def _exchange(self, link: ssl.SSLSocket, deadline: float) -> bool:
        payload = json.dumps(IDENTITY).encode()
        link.settimeout(self._left(deadline))
        link.sendall(
            HEADER.pack(MAGIC, VERSION, HELLO, 0, 0, EPOCH, 0, 0, 0, len(payload)) + payload
        )
        header = HEADER.unpack(self._read(link, HEADER.size, deadline))
        magic, version, kind, epoch, size = *header[:3], header[5], header[-1]
        if (magic, version, kind, epoch) != (MAGIC, VERSION, ERROR, EPOCH) or size > MAX_REPLY:
            return False
        return self._read(link, size, deadline).startswith(VERSION_MISMATCH)

    def answered(self, timeout: float) -> bool:
        """Whether the stage refused the question, as every live stage does, within `timeout` seconds.

        That is one limit for the look-up of the name, the connection, the TLS handshake, the question and
        the reply together. The timeout of an ssl socket holds for a whole handshake, however small the
        pieces it arrives in.
        """
        deadline = time.monotonic() + timeout
        try:
            context = self._tls()
            with self._connect(deadline) as raw:
                raw.settimeout(self._left(deadline))
                with context.wrap_socket(raw) as link:
                    return self._pinned(link) and self._exchange(link, deadline)
        except (OSError, ValueError, UnsupportedAlgorithm):
            return False
