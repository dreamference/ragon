"""A challenge-only port-80 responder for the first issuance (PUBLIC_WEB PW-12, PW-26).

`ragon web serve` starts its responder only once the setting and a certificate exist
(`ragon-rs/web/src/public_wiring.rs`), so a clean `enable` has none while the authority fetches the
HTTP-01 answer. This one lives for the length of `obtain` only: it binds the node's loopback HTTP port
(`remote_public_route.NODE_HTTP_PORT`, where the box's tunnel ends), answers GET and HEAD of
`/.well-known/acme-challenge/<token>` from the challenge folder, and answers 404 or 405 to everything
else. It is closed on success and on failure.
"""

import threading
from http.server import ThreadingHTTPServer
from pathlib import Path
from types import TracebackType

from dreamference.remote.remote_public_route import NODE_HTTP_PORT
from dreamference.remote.remote_public_route_error import PublicRouteError
from dreamference.remote.remote_public_web_challenge_handler import ChallengeHandler


class ChallengeResponder:
    """Context manager: serves the challenge folder on loopback until the block ends."""

    def __init__(self, folder: Path, port: int = NODE_HTTP_PORT) -> None:
        """`port` 0 picks a free one (tests); the real port is `self.port` once entered."""
        self.folder, self.port = folder, port
        self._server: ThreadingHTTPServer | None = None
        self._thread: threading.Thread | None = None

    def __enter__(self) -> "ChallengeResponder":
        """Binds loopback only; a port that is taken is a refusal, never a silent skip."""
        try:
            self._server = ThreadingHTTPServer(
                ("127.0.0.1", self.port),
                type("Handler", (ChallengeHandler,), {"folder": self.folder}),
            )
        except OSError as error:
            raise PublicRouteError(
                f"cannot listen on 127.0.0.1:{self.port} for the certificate challenge ({error}); "
                "stop `ragon web` and try again"
            ) from error
        self._server.daemon_threads = True
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)
        self._thread.start()
        return self

    def __exit__(
        self,
        kind: type[BaseException] | None,
        error: BaseException | None,
        trace: TracebackType | None,
    ) -> None:
        """Closes the socket and waits for the thread, on success and on failure alike."""
        if self._server is not None:
            self._server.shutdown()
            self._server.server_close()
        if self._thread is not None:
            self._thread.join(timeout=5)
