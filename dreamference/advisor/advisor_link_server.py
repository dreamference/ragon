"""The advisor front's port for the cluster's primary (FRONTDOOR R34, tracker #1122).

The front answers the sessions of its own machine on loopback. Everybody else's questions come from
the primary, which has checked who asks: this port takes the certificate of the primary that this
machine follows, and no other (R35, R36). Both ports share one generator and one lock, so the pair
still answers one question at a time.

The model gate does not carry these requests, because an advisor machine runs no model server
(tracker #2862) and so has no gate.
"""

import socket
import sys
import threading
import time
from http.server import ThreadingHTTPServer
from pathlib import Path
from typing import Any, Final

from dreamference.advisor.advisor_http_handler import AdvisorHttpHandler
from dreamference.advisor.stage_layout import PAIR
from dreamference.advisor.state import AdvisorState
from dreamference.node.cluster_tls import ClusterTls, ClusterTlsError

BIND: Final[str] = "0.0.0.0"  # as a node's link port; only the primary gets past TLS
HANDSHAKE_S: Final[float] = 10.0
# How often a machine without a certificate of a cluster looks whether it has one now.
FOLLOW_S: Final[float] = 5.0


class AdvisorLinkServer(ThreadingHTTPServer):
    """The front's routes over mutual TLS."""

    daemon_threads = True

    def __init__(self, front: Any, root: Path, port: int) -> None:  # noqa: ANN401
        """Bind the port.

        Args:
            front: The loopback server, whose generator, model, readiness and lock this one shares.
            root: The advisor's folder of the setup.
            port: The port; 0 picks a free one.

        Raises:
            ClusterTlsError: This machine has no certificate of a cluster.
            OSError: The port is taken.
        """
        # It reads renewed files at the next handshake, and none succeeds once they are gone.
        self._context = ClusterTls.node_server_context()
        super().__init__((BIND, port), AdvisorHttpHandler)
        self.generator, self.ready, self.busy = front.generator, front.ready, front.busy
        self.model = front.model
        self._root = root

    @property
    def peer(self) -> str:
        """The node id of the machine with the other half, for the primary's list."""
        return AdvisorState.read(self._root).peer_node

    @property
    def peers(self) -> list[str]:
        """Every other machine of a chain, for the primary's list; empty for a pair."""
        state = AdvisorState.read(self._root)
        return list(state.others().values()) if len(state.machines) > PAIR.stages else []

    def finish_request(self, request: Any, client_address: Any) -> None:  # noqa: ANN401
        """Shake hands in the request's own thread, so a silent caller holds up no other."""
        request.settimeout(HANDSHAKE_S)
        with self._context.wrap_socket(request, server_side=True) as link:
            link.settimeout(None)
            link.setsockopt(socket.SOL_SOCKET, socket.SO_KEEPALIVE, 1)
            super().finish_request(link, client_address)

    def handle_error(self, request: Any, client_address: Any) -> None:  # noqa: ANN401
        """Say nothing of a caller that was turned away or left."""
        if not isinstance(sys.exception(), OSError):
            super().handle_error(request, client_address)

    @classmethod
    def follow(cls, front: Any, root: Path, port: int) -> None:  # noqa: ANN401
        """Open the port in the background, as soon as this machine belongs to a cluster.

        Args:
            front: As for the constructor.
            root: As for the constructor.
            port: As for the constructor.
        """
        threading.Thread(target=cls._serve, args=(front, root, port), daemon=True).start()

    @classmethod
    def _serve(cls, front: Any, root: Path, port: int) -> None:  # noqa: ANN401
        told = ""
        while True:
            try:
                server = cls(front, root, port)
            except ClusterTlsError:
                pass  # a machine of no cluster: only its own sessions ask
            except (OSError, OverflowError) as error:
                if str(error) != told:
                    told = str(error)
                    sys.stderr.write(f"the advisor has no port for its primary: {error}\n")
            else:
                server.serve_forever()
            time.sleep(FOLLOW_S)
