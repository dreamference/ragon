"""Bound the connections and read time of a local CPU inference sidecar."""

import socket
import threading
from collections.abc import Callable
from contextlib import suppress
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Final, cast

IPV6_MARK: Final[str] = ":"
ADMISSION_SECONDS: Final[float] = 0.05
READ_SECONDS: Final[float] = 15.0
BUSY_BODY: Final[bytes] = b'{"error":"sidecar busy"}'
BUSY: Final[bytes] = (
    b"HTTP/1.0 503 Service Unavailable\r\nConnection: close\r\nContent-Type: application/json\r\n"
    + f"Content-Length: {len(BUSY_BODY)}\r\n\r\n".encode("ascii")
    + BUSY_BODY
)


class SidecarHTTPServer(ThreadingHTTPServer):
    """Admit one request before creating a worker, reading a body or running inference."""

    request_queue_size = 5

    def __init__(
        self, address: tuple[str, int], handler: Callable[..., BaseHTTPRequestHandler]
    ) -> None:
        """Install the admission lock before binding the listener."""
        self._active = threading.Lock()
        # An IPv6 loopback literal needs an IPv6 listener; the default family is IPv4.
        if IPV6_MARK in address[0]:
            self.address_family = socket.AF_INET6
        super().__init__(address, handler)

    def process_request(
        self, request: socket.socket | tuple[bytes, socket.socket], client_address: tuple[str, int]
    ) -> None:
        """Refuse excess connections on the accept thread without waiting for the client."""
        connection = cast("socket.socket", request)  # HTTPServer accepts TCP streams.
        if not self._active.acquire(timeout=ADMISSION_SECONDS):
            with suppress(OSError):
                connection.setblocking(False)
                connection.send(BUSY)
            self.shutdown_request(request)
            return
        try:
            connection.settimeout(READ_SECONDS)
            super().process_request(request, client_address)
        except BaseException:
            self._active.release()
            raise

    def process_request_thread(
        self, request: socket.socket | tuple[bytes, socket.socket], client_address: tuple[str, int]
    ) -> None:
        """Give headers and body a shared wall-clock read deadline."""

        def end_read() -> None:
            with suppress(OSError):
                cast("socket.socket", request).shutdown(socket.SHUT_RD)

        deadline = threading.Timer(READ_SECONDS, end_read)
        try:
            deadline.start()
            super().process_request_thread(request, client_address)
        finally:
            deadline.cancel()
            self._active.release()
