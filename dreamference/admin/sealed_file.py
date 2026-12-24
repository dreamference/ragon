"""A file that is encrypted and authenticated as a stream, for backups too large for memory.

It is a row of chunks, each encrypted with AES-256-GCM. A chunk's number, whether it is the last one
and the file's name are authenticated with it, so a chunk that is missing, moved or from another file
is noticed. A key is for one file only: the chunk numbers are the nonces.
"""

import io
import struct
from typing import IO, Final

from cryptography.exceptions import InvalidTag
from cryptography.hazmat.primitives.ciphers.aead import AESGCM

from dreamference.admin.backup_error import BackupError

CHUNK: Final[int] = 1024 * 1024
TAG: Final[int] = 16
NONCE: Final[struct.Struct] = struct.Struct(">IQ")
LENGTH: Final[struct.Struct] = struct.Struct(">?I")
DAMAGED: Final[str] = "The file with the users' folders is missing or was changed: {file}."


class SealedFile:
    """The two ends of such a file."""

    class Writer(io.RawIOBase):
        """Encrypts what is written to it, chunk by chunk."""

        def __init__(self, target: IO[bytes], key: bytes, name: str) -> None:
            """Binds the open file, its own random key and its name."""
            super().__init__()
            self.target, self.cipher, self.name = target, AESGCM(key), name.encode()
            self.waiting = bytearray()
            self.count = 0

        def writable(self) -> bool:
            """Returns True."""
            return True

        def write(self, data) -> int:
            """Takes the data; whole chunks are written at once."""
            self.waiting += data
            while len(self.waiting) > CHUNK:
                self._put(bytes(self.waiting[:CHUNK]), last=False)
                del self.waiting[:CHUNK]
            return len(data)

        def finish(self) -> None:
            """Writes the last chunk; a file without one is refused when it is read."""
            self._put(bytes(self.waiting), last=True)

        def _put(self, data: bytes, *, last: bool) -> None:
            head = LENGTH.pack(last, len(data) + TAG)
            nonce = NONCE.pack(0, self.count)
            self.target.write(head + self.cipher.encrypt(nonce, data, head + self.name))
            self.count += 1

    class Reader(io.RawIOBase):
        """Decrypts what `Writer` wrote; anything changed raises `BackupError`."""

        def __init__(self, source: IO[bytes], key: bytes, name: str) -> None:
            """Binds the open file, its key and the name it was written under."""
            super().__init__()
            self.source, self.cipher, self.name = source, AESGCM(key), name
            self.ready = b""
            self.count = 0
            self.done = False

        def readable(self) -> bool:
            """Returns True."""
            return True

        def readinto(self, buffer) -> int:
            """Fills the buffer with authenticated data only."""
            while not self.ready and not self.done:
                self._next()
            size = min(len(buffer), len(self.ready))
            buffer[:size], self.ready = self.ready[:size], self.ready[size:]
            return size

        def _next(self) -> None:
            head = self.source.read(LENGTH.size)
            try:
                last, length = LENGTH.unpack(head)
                if length > CHUNK + TAG:
                    raise ValueError("length")
                self.ready = self.cipher.decrypt(
                    NONCE.pack(0, self.count), self.source.read(length), head + self.name.encode()
                )
            except (struct.error, ValueError, InvalidTag) as error:
                raise BackupError(DAMAGED.format(file=self.name)) from error
            self.count += 1
            self.done = bool(last)


__all__ = ["CHUNK", "DAMAGED", "SealedFile"]
