"""What a new node holds once it has checked which primary answers."""

from collections.abc import Callable
from typing import NamedTuple

Wire = Callable[[str, str, dict[str, str]], tuple[int, dict[str, object]]]


class PrimaryLink(NamedTuple):
    """A primary whose identity was checked, and the call that reaches it."""

    node: str
    ca_fingerprint: str
    call: Wire
