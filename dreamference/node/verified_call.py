"""A call to a primary that carries the authority it was checked by."""

from dataclasses import dataclass

from dreamference.node.primary_link import Wire


@dataclass(frozen=True)
class VerifiedCall:
    """A call to a primary over TLS, with the authority (PEM) that every connection is checked by."""

    send: Wire
    authority: bytes

    def __call__(
        self, method: str, path: str, fields: dict[str, str]
    ) -> tuple[int, dict[str, object]]:
        """Sends one request, as `send`."""
        return self.send(method, path, fields)
