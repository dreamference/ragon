"""What a new node holds once it has checked which primary answers."""

from collections.abc import Callable
from dataclasses import dataclass
from typing import NamedTuple

Wire = Callable[[str, str, dict[str, str]], tuple[int, dict[str, object]]]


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


class PrimaryLink(NamedTuple):
    """A primary whose identity was checked, and the call that reaches it."""

    node: str
    ca_fingerprint: str
    call: Wire
