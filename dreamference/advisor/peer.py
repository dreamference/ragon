"""A trusted advisor peer."""

from dataclasses import dataclass
from pathlib import Path
from typing import Any


@dataclass(frozen=True)
class Peer:
    """A trusted advisor peer: a paired node and the key it is reached with."""

    node: str
    name: str
    identity: Path
    record: dict[str, Any]
