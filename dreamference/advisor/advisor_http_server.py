"""The loopback HTTP server over one generator."""

import threading
from collections.abc import Callable
from http.server import ThreadingHTTPServer

from dreamference.advisor.advisor_http_handler import AdvisorHttpHandler
from dreamference.advisor.http_constants import DEFAULT_PORT, HOST
from dreamference.advisor.stage_generator import StageGenerator


class AdvisorHttpServer:
    """The loopback HTTP server over one generator; one answer at a time (others get 429)."""

    def __init__(
        self, generator: StageGenerator, ready: Callable[[], bool], port: int = DEFAULT_PORT
    ) -> None:
        """Binds the loopback port (0 picks a free one); `ready` is the state `/v1/models` gives."""
        self.generator = generator
        self.httpd = ThreadingHTTPServer((HOST, port), AdvisorHttpHandler)
        self.httpd.generator = generator  # type: ignore[attr-defined]
        self.httpd.ready = ready  # type: ignore[attr-defined]
        self.httpd.busy = threading.Lock()  # type: ignore[attr-defined]

    @property
    def port(self) -> int:
        """The bound port."""
        return self.httpd.server_address[1]

    def serve_forever(self) -> None:
        """Serves until shut down."""
        self.httpd.serve_forever()
