"""The bounded server of the challenge responder: a fixed number of connections, all closable on exit."""

import contextlib
import socket
import socketserver
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Final

from dreamference.remote.remote_public_web_proxied_handler import shut

MAX_CONNECTIONS: Final[int] = 16
_Request = socket.socket | tuple[bytes, socket.socket]


class BoundedServer(ThreadingHTTPServer):
    """Serves at most `MAX_CONNECTIONS` at a time and remembers its sockets to close them on exit."""

    daemon_threads = True
    block_on_close = False

    def __init__(self, address: tuple[str, int], handler: type[BaseHTTPRequestHandler]) -> None:
        """Binds `address`; at most `MAX_CONNECTIONS` requests are served at once."""
        self._slots = threading.BoundedSemaphore(MAX_CONNECTIONS)
        self._live: set[socket.socket] = set()
        self._guard = threading.Lock()
        super().__init__(address, handler)

    def process_request(self, request: _Request, client_address: tuple[str, int]) -> None:
        """Hands the connection to a thread, or closes it at once when all slots are busy."""
        if not self._slots.acquire(blocking=False):
            self.shutdown_request(request)
            return
        with self._guard:
            if isinstance(request, socket.socket):
                self._live.add(request)
        super().process_request(request, client_address)

    def process_request_thread(self, request: _Request, client_address: tuple[str, int]) -> None:
        """As the base, then frees the slot."""
        try:
            socketserver.ThreadingMixIn.process_request_thread(self, request, client_address)
        finally:
            with self._guard:
                self._live.discard(request)  # type: ignore[arg-type]
            self._slots.release()

    def close_connections(self) -> None:
        """Closes every accepted socket still open."""
        with self._guard:
            live = list(self._live)
        for request in live:
            shut(request)
            with contextlib.suppress(OSError):
                request.close()
