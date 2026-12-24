"""The HTTPS connection of a node to the primary it follows (tracker #2199)."""

import contextlib
import functools
import http.client
import ssl
import urllib.request
from pathlib import Path
from typing import Final

from dreamference.node import primary_door

# Beside the pin, by the launcher's name for it (`pin.rs`): the authority of the primary's own machine,
# which its model port shows, for a node whose pin is the cluster's (tracker #2330). No pin itself: it
# counts only while there is one, and goes with it.
MACHINE_CA: Final = "machine-ca.pem"


class PrimaryConnection(http.client.HTTPSConnection):
    """A connection to the pinned primary: at its model port, else at its door.

    A port where no connection is made leads to the door. So does another certificate at the model port
    when the cluster's authority is pinned, which that port never shows, and the door proves by it to be
    the primary's; it then gives the machine's own authority for the next time. With the machine's own
    pinned, another certificate there is refused, as it always was.
    """

    def __init__(
        self, host: str, *, timeout: float, context: ssl.SSLContext, node: str, pin: Path
    ) -> None:
        """Names the primary; nothing is opened yet.

        Args:
            host: The primary's address, with the model port.
            timeout: For each step of the connection, in seconds.
            context: What is trusted at the model port.
            node: The primary's id.
            pin: The file with its authority as this node pinned it (PEM).
        """
        super().__init__(host, timeout=timeout, context=context)
        self._door = primary_door.PrimaryDoor(self.host, node, timeout)
        self._pin = pin
        self._pinned = pin.read_bytes()
        self._trust = context

    @classmethod
    def opener(cls, context: ssl.SSLContext, node: str, pin: Path) -> urllib.request.OpenerDirector:
        """An opener whose `https` requests go through such connections (see `__init__`)."""
        made = functools.partial(cls, node=node, pin=pin, context=context)

        class Handler(urllib.request.HTTPSHandler):
            def https_open(self, req: urllib.request.Request) -> http.client.HTTPResponse:
                return self.do_open(made, req)

        return urllib.request.build_opener(Handler(context=context))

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
        try:
            self.sock = self._trust.wrap_socket(self.sock, server_hostname=self.host)
        except ssl.SSLCertVerificationError as refused:
            self.sock = None
            try:
                self.sock = self._door.direct(self._pinned)
            except (OSError, ValueError):
                raise refused from None
            self._keep_machine()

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


__all__ = ["MACHINE_CA", "PrimaryConnection"]
