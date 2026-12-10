"""The request handler of the challenge responder: a PROXY v2 header from loopback first, then HTTP."""

import contextlib
import socket
import struct
import threading
from typing import Final

from dreamference.remote.remote_public_route import RemotePublicRoute
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_challenge_handler import ChallengeHandler

DEADLINE_S: Final[float] = 10.0
_PROXY_FIXED: Final[int] = 16
_PROXY_MAX_BODY: Final[int] = 48


def shut(sock: socket.socket) -> None:
    """Shuts a socket both ways, ignoring one that is already gone."""
    with contextlib.suppress(OSError):
        sock.shutdown(socket.SHUT_RDWR)


class ProxiedHandler(ChallengeHandler):
    """Reads and checks the PROXY v2 header, under a total deadline, before any HTTP."""

    def handle(self) -> None:
        """Closes the connection unanswered unless a valid header from loopback comes first."""
        timer = threading.Timer(DEADLINE_S, self._cut)
        timer.daemon = True
        timer.start()
        try:
            prefix = self.rfile.read(_PROXY_FIXED)
            if len(prefix) < _PROXY_FIXED:
                return
            length = struct.unpack("!H", prefix[14:16])[0]
            body = self.rfile.read(length) if length <= _PROXY_MAX_BODY else b""
            RemotePublicRoute.read_proxy_v2(prefix + body, self.client_address[0])
            super().handle()
        except (PublicRouteError, OSError, ValueError, struct.error):
            return
        finally:
            timer.cancel()

    def _cut(self) -> None:
        """The deadline: shuts the socket so a blocked read or write ends."""
        shut(self.request)
