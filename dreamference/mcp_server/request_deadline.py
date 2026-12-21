"""The end of one web tool call's requests, however slowly the server sends them."""

import contextlib
import os
import socket
import threading
from types import TracebackType
from typing import Final, Self, cast

import urllib3
from urllib3.connection import HTTPConnection

WINDOWS_OS: Final[str] = "nt"

# The deadline of the call running on this thread, which its connections register with.
_CALL = threading.local()

# urllib3's pool classes (plain, TLS, SOCKS) and the same with connections that register.
_Pool = type[urllib3.HTTPConnectionPool]
_DEADLINE_POOLS: dict[_Pool, _Pool] = {}


class RequestDeadline:
    """The end of one call's requests, a fixed time after the call starts.

    The per-read timeout leaves a server sending a byte every few seconds, in the TLS handshake,
    the headers or the body, free to hold the call as long as it likes. While the deadline is
    entered, every socket a connection from `deadline_pools` opens on this thread is registered
    here (a duplicate of it, which stays valid when TLS takes the socket over); when it passes,
    each is shut down, which wakes a read blocked on it, and one opened later is shut down at
    once, and after TLS wraps a socket the wrapper replaces it as the one closed on Windows.
    Connecting is not covered: it ends at the connect timeout for each of the host's
    addresses.
    """

    def __init__(self, seconds: float) -> None:
        """Sets the deadline `seconds` after the block that enters it starts."""
        self.expired = threading.Event()
        self._lock = threading.Lock()
        self._sockets: list[socket.socket] = []
        self._targets: list[socket.socket] = []
        self._timer = threading.Timer(seconds, self._expire)
        self._timer.daemon = True

    def __enter__(self) -> Self:
        """Starts the clock and makes this the deadline of the calling thread's connections."""
        self._timer.start()
        _CALL.deadline = self
        return self

    def __exit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        trace: TracebackType | None,
    ) -> None:
        """Stops the clock and lets go of the duplicates; the sockets themselves stay open."""
        _CALL.deadline = None
        self._timer.cancel()
        with self._lock:
            for handle in self._sockets:
                handle.close()
            self._sockets.clear()
            self._targets.clear()

    def attach(self, sock: socket.socket) -> None:
        """Registers a socket the call opened, shutting it down if the deadline has passed."""
        with self._lock:
            handle = sock.dup()
            self._sockets.append(handle)
            self._targets.append(sock)
            if self.expired.is_set():
                self._shut(handle, sock)

    def retarget(self, old: socket.socket, new: socket.socket) -> None:
        """Replaces `old` by `new`, the socket that owns its handle after TLS wrapped it."""
        with self._lock:
            for index, target in enumerate(self._targets):
                if target is old:
                    self._targets[index] = new
                    if self.expired.is_set():
                        self._shut(self._sockets[index], new)

    def _expire(self) -> None:
        with self._lock:
            self.expired.set()
            for handle, target in zip(self._sockets, self._targets, strict=False):
                with contextlib.suppress(Exception):  # one bad target must not stop the rest
                    self._shut(handle, target)

    @staticmethod
    def _shut(handle: socket.socket, target: socket.socket | None = None) -> None:
        with contextlib.suppress(OSError):
            handle.shutdown(socket.SHUT_RDWR)
        if target is not None and os.name == WINDOWS_OS:
            with contextlib.suppress(OSError):
                handle.close()
            owner = _owning_socket(target)
            if owner is not None:
                with contextlib.suppress(OSError):
                    super(socket.socket, owner).close()


def _owning_socket(target: object) -> socket.socket | None:
    """The real socket behind `target`, unwrapping urllib3's SSLTransport (TLS-in-TLS)."""
    for _ in range(8):
        if isinstance(target, socket.socket):
            return target
        target = getattr(target, "socket", None)
        if target is None:
            return None
    return None


def deadline_pools(pools: dict[str, _Pool]) -> dict[str, _Pool]:
    """A pool manager's pool classes, each with connections that register with the deadline.

    Args:
        pools: The manager's `pool_classes_by_scheme`.

    Returns:
        dict[str, type[urllib3.HTTPConnectionPool]]: The same schemes, mapped to subclasses whose
            connections register each socket they open with the thread's RequestDeadline.
    """
    for pool in pools.values():
        if pool not in _DEADLINE_POOLS:
            # Typed as urllib3's protocol; every connection class it ships is an HTTPConnection.
            connection = cast(type[HTTPConnection], pool.ConnectionCls)
            _DEADLINE_POOLS[pool] = type(
                pool.__name__, (pool,), {"ConnectionCls": _registering(connection)}
            )
    return {scheme: _DEADLINE_POOLS[pool] for scheme, pool in pools.items()}


def _registering(connection: type[HTTPConnection]) -> type[HTTPConnection]:
    """`connection`'s subclass whose new sockets register with the thread's deadline."""

    def new_conn(self: HTTPConnection) -> socket.socket:
        sock = connection._new_conn(self)
        deadline = getattr(_CALL, "deadline", None)
        if deadline is not None:
            deadline.attach(sock)
            self._deadline_raw = (deadline, sock)  # type: ignore[attr-defined]
        return sock

    def connect(self: HTTPConnection) -> None:
        connection.connect(self)
        registered = getattr(self, "_deadline_raw", None)
        if registered is not None and self.sock is not None and self.sock is not registered[1]:
            # TLS wrapping handed the raw socket's handle to the wrapper: expiry must close that.
            registered[0].retarget(registered[1], self.sock)

    return type(
        connection.__name__, (connection,), {"_new_conn": new_conn, "connect": connect}
    )
