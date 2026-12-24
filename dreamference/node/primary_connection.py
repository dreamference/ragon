"""The HTTPS connection of a node to the primary it follows (tracker #2199)."""

import contextlib
import functools
import http.client
import ssl
import urllib.request
from pathlib import Path
from typing import Final

from dreamference.node import primary_door
from dreamference.node.primary_trust import PrimaryTrust

# Beside the pin, by the launcher's name for it (`pin.rs`): the authority of the primary's own machine,
# which its model port shows, for a node whose pin is the cluster's (tracker #2330). No pin itself: it
# counts only while there is one, and goes with it.
MACHINE_CA: Final = "machine-ca.pem"
# Beside the pin likewise: the cluster's authority, which the door shows, for a node whose pin is the
# machine's own (tracker #2047).
DOOR_CA: Final = "door-ca.pem"


class PrimaryConnection(http.client.HTTPSConnection):
    """A connection to the pinned primary: at its model port, else at its door.

    A port where no connection is made leads to the door. So does another certificate at the model port
    when the cluster's authority is pinned, and the door proves by it to be the primary's; it then gives
    the machine's own authority, which that port shows, for the next time. With the machine's own
    pinned, another certificate there is refused, as it always was.

    The cluster's authority signs for every machine of the cluster, so a certificate of it counts at the
    model port, too, only when it names the primary's id (`PrimaryTrust`, tracker #2466).
    """

    def __init__(self, host: str, *, timeout: float, node: str, pin: Path) -> None:
        """Names the primary; nothing is opened yet.

        Args:
            host: The primary's address, with the model port.
            timeout: For each step of the connection, in seconds.
            node: The primary's id.
            pin: The file with its authority as this node pinned it (PEM).

        Raises:
            OSError: The pin cannot be read, or is no certificate.
        """
        self._pin = pin
        self._pinned = pin.read_bytes()
        try:
            authority = ssl.PEM_cert_to_DER_cert(self._pinned.decode("ascii").strip())
        except ValueError as error:
            raise OSError(f"{pin} is no certificate") from error
        self._trust = PrimaryTrust(authority, False, node)
        kept = pin.with_name(MACHINE_CA)
        if kept.is_file():
            self._trust.load_verify_locations(cafile=str(kept))
        super().__init__(host, timeout=timeout, context=self._trust)
        self._door = primary_door.PrimaryDoor(self.host, node, timeout)

    @classmethod
    def opener(cls, node: str, pin: Path) -> urllib.request.OpenerDirector:
        """An opener whose `https` requests go through such connections (see `__init__`)."""
        made = functools.partial(cls, node=node, pin=pin)

        class Handler(urllib.request.HTTPSHandler):
            def https_open(self, req: urllib.request.Request) -> http.client.HTTPResponse:
                return self.do_open(made, req)

        return urllib.request.build_opener(Handler())

    def connect(self) -> None:
        """Connects at the model port, or at the door when nobody answers there."""
        if self.port == primary_door.DOOR_PORT:
            self._connect_at_door()
            return
        try:
            http.client.HTTPConnection.connect(self)
        except OSError as closed:
            try:
                self._connect_at_door()
            except (OSError, ValueError, http.client.HTTPException) as error:
                raise OSError(f"{closed}; at its door: {error}") from error
            return
        refused = self._secure()
        if refused is None:
            return
        # Only the link is ended: `close` would also forget the request that is waiting for its answer.
        self.sock.close()
        self.sock = None
        try:
            self.sock = self._door.direct(self._pinned)
        except (OSError, ValueError):
            raise refused from None
        self._keep_machine()

    def _secure(self) -> OSError | None:
        """Starts TLS at the model port; returns why its certificate is not the primary's, if it is not.

        Raises:
            OSError: The handshake failed for another reason.
        """
        try:
            self.sock = self._trust.wrap_socket(self.sock)
        except ssl.SSLCertVerificationError as refused:
            return refused
        try:
            self._trust.check(self.sock)
        except OSError as refused:
            return refused
        except ValueError as unreadable:
            return OSError(f"its certificate cannot be read ({unreadable})")
        return None

    def _connect_at_door(self) -> None:
        self.sock = self._door.connect(self._pinned)
        self._keep_machine()

    def _keep_machine(self) -> None:
        """Keeps the authority of the primary's model port, when the pin is the cluster's.

        A request never fails for it: without it the door is asked as before.
        """
        from dreamference.vllm_server.model_gate_tls import ModelGateTls

        kept = self._pin.with_name(MACHINE_CA)
        if not self._door.pinned_is_clusters or kept.is_file():
            return
        with contextlib.suppress(OSError, ValueError):
            own = self._door.machine_authority(self._pinned)
            if self._pin.read_bytes() == self._pinned:
                ModelGateTls.write_private(kept, own)


__all__ = ["DOOR_CA", "MACHINE_CA", "PrimaryConnection"]
