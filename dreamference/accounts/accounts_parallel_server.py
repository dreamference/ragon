"""Bound concurrent HTTP requests while the primary waits on a company provider."""

import socket
import threading
import time
from collections.abc import Callable, Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Final

from dreamference.accounts.accounts_enterprise_provider import PROVIDER_IO_SCOPE

Request = socket.socket | tuple[bytes, socket.socket]
MAX_CONNECTIONS: Final[int] = 8
# Running and waiting together, below MAX_CONNECTIONS so other requests keep free slots.
MAX_CALLBACKS: Final[int] = 4


class AccountsParallelServer(ThreadingHTTPServer):
    """Keep account operations serial while callbacks take turns waiting on their provider."""

    def __init__(
        self, address: tuple[str, int], handler: Callable[..., BaseHTTPRequestHandler]
    ) -> None:
        """Reserve a bounded number of connection slots before starting any thread."""
        self.writer_refusal: str | None = None
        self.maintenance: Callable[[], None] | None = None
        self._next_maintenance = time.monotonic() + 3600
        self._connections = threading.BoundedSemaphore(MAX_CONNECTIONS)
        self._accounts = threading.Lock()
        self._callbacks = threading.BoundedSemaphore(MAX_CALLBACKS)
        self._provider = threading.Lock()
        super().__init__(address, handler)

    def service_actions(self) -> None:
        """Run primary maintenance hourly, unless this writer was replaced meanwhile."""
        super().service_actions()
        now = time.monotonic()
        if self.maintenance is not None and now >= self._next_maintenance:
            self._next_maintenance = now + 3600
            with self.account_request(callback=False):
                # The refusal can arrive while this waits for the account lock.
                if not self.writer_refusal:
                    self.maintenance()

    def process_request(self, request: Request, client_address: tuple[str, int]) -> None:
        """Hold new connections in the listen queue while every slot is taken."""
        self._connections.acquire()
        try:
            super().process_request(request, client_address)
        except BaseException:
            self._connections.release()
            raise

    def process_request_thread(self, request: Request, client_address: tuple[str, int]) -> None:
        """Release the connection slot even when the client disconnects."""
        try:
            super().process_request_thread(request, client_address)
        finally:
            self._connections.release()

    @contextmanager
    def account_request(self, *, callback: bool) -> Iterator[bool]:
        """Serialize account operations; queue provider callbacks without holding them up.

        Yields False, and admits nothing, when too many callbacks are already waiting.
        """
        if not callback:
            with self._accounts:
                yield True
            return
        if not self._callbacks.acquire(blocking=False):
            yield False
            return
        try:
            with self._provider, self._accounts:
                token = PROVIDER_IO_SCOPE.set(self.provider_io)
                try:
                    yield True
                finally:
                    PROVIDER_IO_SCOPE.reset(token)
        finally:
            self._callbacks.release()

    @contextmanager
    def provider_io(self) -> Iterator[None]:
        """Let another account request run during transport, reacquiring even on failure."""
        self._accounts.release()
        try:
            yield
        finally:
            self._accounts.acquire()
