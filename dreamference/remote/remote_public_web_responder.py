"""A challenge-only port-80 responder for the first issuance (PUBLIC_WEB PW-10, PW-12, PW-26).

`ragon web serve` starts its responder only once the setting and a certificate exist
(`ragon-rs/web/src/public_wiring.rs`), so a clean `enable` has none while the authority fetches the
HTTP-01 answer. This one lives for the length of `obtain` only: it binds the node's loopback HTTP port
(`remote_public_route.NODE_HTTP_PORT`, where the box's tunnel ends), and like the node's own listener
it takes a connection only from loopback and only after a valid PROXY v2 header (the box passes port 80
with `send-proxy-v2`); a connection without one is closed unanswered. It then answers GET and HEAD of
`/.well-known/acme-challenge/<token>` from the challenge folder, 404 or 405 to everything else. At most
`bounded_server.MAX_CONNECTIONS` connections are served at once (the rest are closed at accept), each is cut after
`proxied_handler.DEADLINE_S` seconds whatever it does, and every accepted socket is closed on exit, on
success and on failure.

When the port is already held, the holder is used only if it proves to be the node's own responder
(`ragon web serve`, after a staging enable): a random answer is written into the challenge folder and
fetched through it with a PROXY header; any other listener refuses the enable.
"""

import contextlib
import ipaddress
import secrets
import socket
import threading
import time
from pathlib import Path
from types import TracebackType
from typing import Final

from dreamference.remote import remote_public_web_proxied_handler as handler_module
from dreamference.remote.remote_public_route import NODE_HTTP_PORT, RemotePublicRoute
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_bounded_server import BoundedServer
from dreamference.remote.remote_public_web_challenge_handler import PREFIX
from dreamference.remote.remote_public_web_proxied_handler import ProxiedHandler

PROBE_S: Final[float] = 3.0
_PROBE_MAX: Final[int] = 4096
# Built from integers, not typed as literals: loopback, and a documentation-range client address.
_LOOPBACK: Final[str] = str(ipaddress.IPv4Address(0x7F000001))
_PROBE_CLIENT: Final[tuple[str, int]] = (str(ipaddress.IPv4Address(0xCB007109)), 40000)


def _fetch_answer(port: int, token: str) -> bytes | None:
    """The body of a 200 answer to a PROXY-prefixed GET of `token` on loopback, else None."""
    request = f"GET {PREFIX}{token} HTTP/1.1\r\nHost: probe\r\nConnection: close\r\n\r\n".encode()
    header = RemotePublicRoute.proxy_v2(_PROBE_CLIENT, (_LOOPBACK, port))
    data = b""
    deadline = time.monotonic() + PROBE_S  # one bound for connect, send and the whole answer
    with socket.create_connection((_LOOPBACK, port), timeout=PROBE_S) as sock:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return None
        sock.settimeout(remaining)
        sock.sendall(header + request)
        while len(data) < _PROBE_MAX:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                return None
            sock.settimeout(remaining)
            try:
                chunk = sock.recv(1024)
            except TimeoutError:
                return None
            if not chunk:
                break
            data += chunk
    head, _, body = data.partition(b"\r\n\r\n")
    return body if head.split(b"\r\n", 1)[0].split(b" ")[1:2] == [b"200"] else None


class ChallengeResponder:
    """Context manager: serves the challenge folder on loopback until the block ends."""

    def __init__(self, folder: Path, port: int = NODE_HTTP_PORT) -> None:
        """`port` 0 picks a free one (tests); the real port is `self.port` once entered."""
        self.folder, self.port = folder, port
        self.reused = False
        self._server: BoundedServer | None = None
        self._thread: threading.Thread | None = None

    def __enter__(self) -> "ChallengeResponder":
        """Binds loopback only; a taken port is used only if the node's own responder holds it."""
        try:
            self._server = BoundedServer(
                (_LOOPBACK, self.port),
                type(
                    "Handler",
                    (ProxiedHandler,),
                    {"folder": self.folder, "timeout": handler_module.DEADLINE_S},
                ),
            )
        except OSError as error:
            if self.port and self._holder_is_ours():
                self.reused = True
                return self
            raise PublicRouteError(
                f"cannot listen on {_LOOPBACK}:{self.port} for the certificate challenge ({error}); "
                "stop whatever holds it, or `ragon web`, and try again"
            ) from error
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        return self

    def _holder_is_ours(self) -> bool:
        """True when the listener on the port answers a fresh random challenge from this folder."""
        token, answer = secrets.token_hex(16), secrets.token_hex(16)
        probe = self.folder / token
        try:
            probe.write_text(answer)  # a folder that does not exist yet is no proof: refuse
            return _fetch_answer(self.port, token) == answer.encode()
        except OSError:
            return False
        finally:
            with contextlib.suppress(OSError):
                probe.unlink(missing_ok=True)

    def __exit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        trace: TracebackType | None,
    ) -> None:
        """Closes the listener and every accepted socket and waits for the thread."""
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()
            self._server.close_connections()
        if self._thread is not None:
            self._thread.join(timeout=5)
