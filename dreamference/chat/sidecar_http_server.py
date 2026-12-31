"""Bound the connections and read time of a local CPU inference sidecar."""

import socket
import threading
from collections.abc import Callable
from contextlib import suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from io import BufferedIOBase
from typing import Final, cast

from dreamference.chat.embedding.unread_body import BACKLOG, drop_unread
from dreamference.config.port_claim import PortClaim

IPV6_MARK: Final[str] = ":"
ADMISSION_SECONDS: Final[float] = 0.05
READ_SECONDS: Final[float] = 15.0
# How long and how much of a refused body is read and dropped after the refusal is sent.
DRAIN_SECONDS: Final[float] = 1.0
DRAIN_BYTES: Final[int] = 128 * 1024 * 1024
# Refused connections being answered and drained at once.
MAX_REFUSALS: Final[int] = 16
# How long the next refusal waits for a place: each is free after one send and one drain at most.
PLACE_SECONDS: Final[float] = 2 * DRAIN_SECONDS + 1.0
BUSY_BODY: Final[bytes] = b'{"error":"sidecar busy"}'
BUSY: Final[bytes] = (
    b"HTTP/1.0 503 Service Unavailable\r\nConnection: close\r\nContent-Type: application/json\r\n"
    + f"Content-Length: {len(BUSY_BODY)}\r\n\r\n".encode("ascii")
    + BUSY_BODY
)


def discard_unread(connection: socket.socket, stream: BufferedIOBase) -> None:
    """Read and drop what the client still sends, within both limits.

    Closing a socket with unread bytes resets the connection, and the client then loses the answer
    that was already sent. Call this after the answer.

    Args:
        connection: The client's socket.
        stream: The handler's reader of it.
    """
    drop_unread(connection, stream, DRAIN_SECONDS, DRAIN_BYTES)


class SidecarHTTPServer(ThreadingHTTPServer):
    """Admit one request before creating a worker, reading a body or running inference."""

    # Callers wait here while a refusal holds the accept thread.
    request_queue_size = BACKLOG

    def __init__(
        self, address: tuple[str, int], handler: Callable[..., BaseHTTPRequestHandler]
    ) -> None:
        """Install the admission lock before binding the listener."""
        self._active = threading.Lock()
        self._request = threading.local()
        self._refusals = threading.BoundedSemaphore(MAX_REFUSALS)
        # An IPv6 loopback literal needs an IPv6 listener; the default family is IPv4.
        if IPV6_MARK in address[0]:
            self.address_family = socket.AF_INET6
        with PortClaim.named(address[1]):
            super().__init__(address, handler)

    def process_request(
        self, request: socket.socket | tuple[bytes, socket.socket], client_address: tuple[str, int]
    ) -> None:
        """Refuse excess connections on the accept thread without waiting for the client."""
        connection = cast("socket.socket", request)  # HTTPServer accepts TCP streams.
        if not self._active.acquire(timeout=ADMISSION_SECONDS):
            self._refuse(connection)
            return
        try:
            connection.settimeout(READ_SECONDS)
            super().process_request(request, client_address)
        except BaseException:
            self._active.release()
            raise

    def _refuse(self, request: socket.socket) -> None:
        """Answer a refused connection, then read what it still sends before closing it.

        Closing with the request unread resets the connection, and a Windows client then loses the
        503. The drain runs on a short thread, within `DRAIN_SECONDS` and `DRAIN_BYTES`. Past
        `MAX_REFUSALS` the accept thread waits for the first free place, and later callers wait in the
        listen queue. Only when none is free within `PLACE_SECONDS` is the answer sent and closed
        at once.

        Args:
            request: The refused client's socket.
        """
        if not self._refusals.acquire(timeout=PLACE_SECONDS):
            with suppress(OSError):
                request.setblocking(False)
                request.send(BUSY)
            self.shutdown_request(request)
            return
        try:
            threading.Thread(target=self._drain_refusal, args=(request,), daemon=True).start()
        except BaseException:
            self._refusals.release()
            self.shutdown_request(request)
            raise

    def _drain_refusal(self, request: socket.socket) -> None:
        """Send the 503, drop the client's unread request within the limits, close, free the place."""
        try:
            with suppress(OSError):
                request.settimeout(DRAIN_SECONDS)
                request.sendall(BUSY)
                with request.makefile("rb") as stream:
                    discard_unread(request, cast("BufferedIOBase", stream))
        finally:
            self.shutdown_request(request)
            self._refusals.release()

    def process_request_thread(
        self, request: socket.socket | tuple[bytes, socket.socket], client_address: tuple[str, int]
    ) -> None:
        """Give headers and body a shared wall-clock read deadline."""

        def end_read() -> None:
            with suppress(OSError):
                cast("socket.socket", request).shutdown(socket.SHUT_RD)

        deadline = threading.Timer(READ_SECONDS, end_read)
        self._request.admitted = True
        try:
            deadline.start()
            super().process_request_thread(request, client_address)
        finally:
            deadline.cancel()
            self.answering()

    def answering(self) -> None:
        """Admit the next request now: this one's work is done and only its answer is left.

        A handler calls it before it writes the answer. Released any later, a client that asks again
        as soon as it has read the answer can be told that the sidecar is busy.
        """
        if getattr(self._request, "admitted", False):
            self._request.admitted = False
            self._active.release()
