"""The HTTPS connection of a node to the primary it follows (tracker #2199)."""

import functools
import http.client
import ssl
import urllib.request

from dreamference.node import primary_door


class PrimaryConnection(http.client.HTTPSConnection):
    """A connection to the pinned primary: at its model port, else at its door.

    Only a port where no connection is made leads to the door. A machine that answers at the model
    port with another certificate is refused there, as it always was.
    """

    def __init__(
        self, host: str, *, timeout: float, context: ssl.SSLContext, node: str, pinned: bytes
    ) -> None:
        """Names the primary; nothing is opened yet.

        Args:
            host: The primary's address, with the model port.
            timeout: For each step of the connection, in seconds.
            context: What is trusted at the model port.
            node: The primary's id.
            pinned: Its authority as this node pinned it (PEM).
        """
        super().__init__(host, timeout=timeout, context=context)
        self._door = primary_door.PrimaryDoor(self.host, node, timeout)
        self._pinned = pinned
        self._trust = context

    @classmethod
    def opener(
        cls, context: ssl.SSLContext, node: str, pinned: bytes
    ) -> urllib.request.OpenerDirector:
        """An opener whose `https` requests go through such connections (see `__init__`)."""
        made = functools.partial(cls, node=node, pinned=pinned, context=context)

        class Handler(urllib.request.HTTPSHandler):
            def https_open(self, req: urllib.request.Request) -> http.client.HTTPResponse:
                return self.do_open(made, req)

        return urllib.request.build_opener(Handler(context=context))

    def connect(self) -> None:
        """Connects at the model port, or at the door when nobody answers there."""
        if self.port == primary_door.DOOR_PORT:
            self.sock = self._door.connect(self._pinned)
            return
        try:
            http.client.HTTPConnection.connect(self)
        except OSError as closed:
            try:
                self.sock = self._door.connect(self._pinned)
            except (OSError, ValueError, http.client.HTTPException) as error:
                raise OSError(f"{closed}; at its door: {error}") from error
            return
        self.sock = self._trust.wrap_socket(self.sock, server_hostname=self.host)


__all__ = ["PrimaryConnection"]
