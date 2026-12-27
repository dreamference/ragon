"""The loopback HTTP server over one generator."""

import threading
from collections.abc import Callable
from http.server import ThreadingHTTPServer

from dreamference.advisor.advisor_http_handler import AdvisorHttpHandler
from dreamference.advisor.http_constants import DEFAULT_PORT, HOST
from dreamference.advisor.stage_generator import StageGenerator
from dreamference.advisor.stage_layout import PAIR


class AdvisorHttpServer:
    """The loopback HTTP server over one generator; one answer at a time (others get 429)."""

    def __init__(
        self,
        generator: StageGenerator,
        ready: Callable[[], bool],
        port: int = DEFAULT_PORT,
        model: str = PAIR.model,
        refusal: Callable[[], str] | None = None,
        known: Callable[[], str] | None = None,
    ) -> None:
        """Binds the loopback port (0 picks a free one).

        `ready` is the state that `/v1/models` gives, and `model` the name it gives. `refusal`
        is for a pair with drafts or 8-bit weights: why no question may be asked now, or "". The generator asks it again
        before each start, and a stream has its headers only once the stage generates. Without it,
        nobody is asked and the headers leave at once. `known` is for a pair with neither: what is
        known already to stand in the way of a question.
        """
        self.generator = generator
        generator.refusal = refusal
        self.httpd = ThreadingHTTPServer((HOST, port), AdvisorHttpHandler)
        self.httpd.generator = generator  # type: ignore[attr-defined]
        self.httpd.model = model  # type: ignore[attr-defined]
        self.httpd.ready = ready  # type: ignore[attr-defined]
        self.httpd.refusal = refusal  # type: ignore[attr-defined]
        self.httpd.known = known  # type: ignore[attr-defined]
        self.httpd.busy = threading.Lock()  # type: ignore[attr-defined]

    @property
    def port(self) -> int:
        """The bound port."""
        return self.httpd.server_address[1]

    def serve_forever(self) -> None:
        """Serves until shut down."""
        self.httpd.serve_forever()
