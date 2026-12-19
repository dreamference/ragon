"""One served name of the public page."""

import dataclasses


@dataclasses.dataclass(frozen=True)
class Served:
    """One served name: which kind, and where its key and chain are."""

    name: str
    kind: str
    pair: str


__all__ = ["Served"]
