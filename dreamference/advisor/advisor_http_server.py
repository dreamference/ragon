"""The loopback HTTP server over one generator."""

import threading
from collections.abc import Callable
from http.server import ThreadingHTTPServer

from dreamference.advisor.advisor_http_handler import AdvisorHttpHandler
from dreamference.advisor.http_constants import DEFAULT_PORT, HOST
from dreamference.advisor.stage_generator import StageGenerator
from dreamference.advisor.stage_layout import PAIR
from dreamference.config.port_claim import PortClaim
from dreamference.numeric_http_server import NumericHTTPServer


class AdvisorHttpServer:
    """The loopback HTTP server over one generator; one answer at a time (others get 429)."""

    def __init__(  # noqa: PLR0913 - one for each thing the front is told
        self,
        generator: StageGenerator,
        ready: Callable[[], bool],
        port: int = DEFAULT_PORT,
        model: str = PAIR.model,
        refusal: Callable[[], str] | None = None,
        known: Callable[[], str] | None = None,
        beside: Callable[[ThreadingHTTPServer], object] | None = None,
    ) -> None:
        """Binds the loopback port (0 picks a free one).

        `ready` is the state that `/v1/models` gives, and `model` the name it gives. `refusal`
        is for a pair with drafts or 8-bit weights: why no question may be asked now, or "". The generator asks it again
        before each start, and a stream has its headers only once the stage generates. Without it,
        the headers leave before the stage generates. `known` is for a pair with neither: in what the
        halves differ, or "", asked once for each question before its stage starts.

        `beside` takes the other port once this one is bound and before it listens, so whoever finds
        this port open knows that both are held.

        Raises:
            PortTakenError: Another program holds one of them; neither is kept.
        """
        self.generator = generator
        generator.refusal = refusal
        self.httpd = NumericHTTPServer((HOST, port), AdvisorHttpHandler, bind_and_activate=False)
        self.httpd.generator = generator  # type: ignore[attr-defined]
        self.httpd.model = model  # type: ignore[attr-defined]
        self.httpd.ready = ready  # type: ignore[attr-defined]
        self.httpd.refusal = refusal  # type: ignore[attr-defined]
        self.httpd.known = known  # type: ignore[attr-defined]
        self.httpd.busy = threading.Lock()  # type: ignore[attr-defined]
        try:
            with PortClaim.named(port):
                self.httpd.server_bind()
            if beside is not None:
                beside(self.httpd)
            with PortClaim.named(port):  # Linux may refuse a port only when it is to listen
                self.httpd.server_activate()
        except BaseException:
            self.httpd.server_close()
            raise

    @property
    def port(self) -> int:
        """The bound port."""
        return self.httpd.server_address[1]

    def serve_forever(self) -> None:
        """Serves until shut down."""
        self.httpd.serve_forever()
