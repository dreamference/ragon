"""Let the sender of a refused upload read the refusal.

Closing a socket with unread bytes resets the connection, and the caller then loses the answer that was
already sent. This file needs the standard library only: it is in the embedding service's folder, and it is
staged beside the Google and the image search services in their containers.
"""

import socket
import time
from contextlib import suppress
from http.server import BaseHTTPRequestHandler
from io import BufferedIOBase
from typing import Final, cast

# How long and how much of an unread body is read and dropped after the answer.
DRAIN_SECONDS: Final[float] = 1.0
DRAIN_BYTES: Final[int] = 128 * 1024 * 1024
# A backlog under this makes macOS reset callers that come at once.
BACKLOG: Final[int] = 128


def drop_unread(
    connection: socket.socket, stream: BufferedIOBase, seconds: float, most: int
) -> None:
    """Read and drop what the caller still sends, within both limits. Call this after the answer.

    Args:
        connection: The caller's socket.
        stream: The handler's reader of it.
        seconds: How long to read.
        most: How many bytes to read.
    """
    end = time.monotonic() + seconds
    with suppress(OSError):
        connection.shutdown(socket.SHUT_WR)
        while most > 0 and (wait := end - time.monotonic()) > 0:
            connection.settimeout(wait)
            dropped = len(stream.read1(min(most, 65536)))
            if not dropped:
                break
            most -= dropped


class UnreadBodyHandler(BaseHTTPRequestHandler):
    """Drops the rest of a request before its connection is closed, whichever answer it got."""

    # A handler sets it once it has read the whole body.
    body_read: bool = False

    def _has_unread(self) -> bool:
        headers = getattr(self, "headers", None)
        if headers is None:  # refused before its headers were read
            return True
        sent = headers.get("Content-Length", "").strip(" 0") or headers.get("Transfer-Encoding")
        return bool(sent) and not self.body_read

    def finish(self) -> None:
        """Drop what is unread, then close."""
        if self._has_unread():
            drop_unread(
                self.connection, cast("BufferedIOBase", self.rfile), DRAIN_SECONDS, DRAIN_BYTES
            )
        super().finish()
