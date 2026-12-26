"""A stage-1 peer for the advisor tests: it speaks the engine's stage link and nothing of the product's.

Written from the engine's `docs/stage-link.md` (sections 1 and 2), apart from the client under test:
mutual TLS 1.3 with the two boxes' Ed25519 keys, then one 40-byte little-endian header and its payload
in each direction. Like the engine, it answers a HELLO of another identity with ERROR and closes, and it
takes a HELLO of its own identity as its new connection (`adopted`), which would cut off an answer.
"""

import contextlib
import json
import socket
import ssl
import struct
import threading
from datetime import UTC, datetime
from pathlib import Path
from typing import ClassVar

from cryptography import x509
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.x509.oid import NameOID


def write_key(path: Path) -> Ed25519PrivateKey:
    """A new pairing key, as `ssh-keygen -t ed25519` writes it."""
    key = Ed25519PrivateKey.generate()
    path.write_bytes(
        key.private_bytes(
            serialization.Encoding.PEM,
            serialization.PrivateFormat.OpenSSH,
            serialization.NoEncryption(),
        )
    )
    path.chmod(0o600)
    return key


def read_key(path: Path | str) -> Ed25519PrivateKey:
    key = serialization.load_ssh_private_key(Path(path).read_bytes(), None)
    assert isinstance(key, Ed25519PrivateKey)
    return key


def public_line(key: Ed25519PrivateKey) -> str:
    raw = key.public_key().public_bytes(
        serialization.Encoding.OpenSSH, serialization.PublicFormat.OpenSSH
    )
    return raw.decode()


def _certificate(key: Ed25519PrivateKey) -> bytes:
    name = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "stage-1")])
    made = (
        x509.CertificateBuilder()
        .subject_name(name)
        .issuer_name(name)
        .public_key(key.public_key())
        .serial_number(7)
        .not_valid_before(datetime(2021, 1, 1, tzinfo=UTC))
        .not_valid_after(datetime(2100, 1, 1, tzinfo=UTC))
        .sign(key, None)
    )
    return made.public_bytes(serialization.Encoding.PEM)


def _private_pem(key: Ed25519PrivateKey) -> bytes:
    return key.private_bytes(
        serialization.Encoding.PEM,
        serialization.PrivateFormat.PKCS8,
        serialization.NoEncryption(),
    )


def _exactly(link: ssl.SSLSocket, size: int) -> bytes:
    data = b""
    while len(data) < size:
        chunk = link.recv(size - len(data))
        if not chunk:
            raise ConnectionError("closed")
        data += chunk
    return data


class StagePeer:
    """Listens as stage 1 and gives `keys` the public key that the box under test must pin.

    `reply` changes what comes back: "error" (the engine's answer to another identity), "silent" (TLS,
    then nothing), "http" (another program behind the same key), "short" (a frame cut off), "ack" (it takes
    any HELLO) or "other error" (an ERROR about something else). `key` and `port` are new ones when not given.
    """

    identity: ClassVar[dict[str, str | int]] = {
        "build": "engine 0123",
        "manifest": "glm53",
        "row_bytes": 32768,
        "stage": 0,
        "stages": 2,
        "fragment_bytes": 256 * 1024,
        "max_message": 32 << 20,
        "window": 64 << 20,
    }

    def __init__(
        self,
        keys,
        *,
        reply: str = "error",
        pinned: bool = True,
        key: Ed25519PrivateKey | None = None,
        port: int = 0,
        host: str = "localhost",
    ) -> None:
        self.reply = reply
        self.adopted = 0  # the connections it took as its new link
        self.hellos: list[
            bytes
        ] = []  # the first header and payload of each client that proved its key
        key = key or Ed25519PrivateKey.generate()
        keys.peer = public_line(key if pinned else Ed25519PrivateKey.generate())
        self._context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        self._context.minimum_version = ssl.TLSVersion.TLSv1_3
        pem = keys.path.with_name("stage-peer.pem")
        pem.write_bytes(_certificate(key) + _private_pem(key))
        self._context.load_cert_chain(pem)
        pem.unlink()
        with contextlib.suppress(ImportError):  # ssl can pin a self-signed certificate only whole
            from dreamference.advisor.stage_hello import StageHello

            own = serialization.load_ssh_private_key(keys.path.read_bytes(), None)
            trusted = StageHello.certificate(own).public_bytes(serialization.Encoding.PEM)
            self._context.load_verify_locations(cadata=trusted.decode())
            self._context.verify_mode = ssl.CERT_REQUIRED
        self.listener = socket.create_server((host, port))
        self.port = self.listener.getsockname()[1]
        threading.Thread(target=self._serve, daemon=True).start()

    def close(self) -> None:
        with contextlib.suppress(OSError):
            self.listener.shutdown(socket.SHUT_RDWR)  # wakes `accept`
        self.listener.close()

    def _serve(self) -> None:
        while True:
            try:
                raw, _ = self.listener.accept()
            except OSError:
                return
            raw.settimeout(5)
            with (
                contextlib.suppress(OSError),
                raw,
                self._context.wrap_socket(raw, server_side=True) as link,
            ):
                self._answer(link)

    def _answer(self, link: ssl.SSLSocket) -> None:
        head = _exactly(link, 40)
        body = _exactly(link, struct.unpack_from("<I", head, 36)[0])
        self.hellos.append(head + body)
        if self.reply == "silent":
            link.recv(1)  # until the client gives up
        elif self.reply == "http":
            link.sendall(
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
        elif self.reply == "short":
            link.sendall(self._frame(head, 22, b"\x03\x00\x00\x00other")[:-2])
        elif self.reply == "ack":
            link.sendall(self._frame(head, 2, body))
        elif self.reply == "other error":
            link.sendall(self._frame(head, 22, b"\x02\x00\x00\x00protocol"))
        elif json.loads(body) == self.identity:
            self.adopted += 1
            link.sendall(self._frame(head, 2, body))
        else:
            link.sendall(self._frame(head, 22, b"\x03\x00\x00\x00other identity"))

    @staticmethod
    def _frame(hello: bytes, kind: int, payload: bytes) -> bytes:
        """A header with the HELLO's epoch (offset 16) and `kind` (offset 6), then the payload."""
        head = bytearray(40)
        head[0:8] = b"GLMS" + struct.pack("<HH", 1, kind)
        head[16:20] = hello[16:20]
        struct.pack_into("<I", head, 36, len(payload))
        return bytes(head) + payload
