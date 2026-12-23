"""The primary's note about one node's certificate."""

from typing import TypedDict


class NodeCertificateRecord(TypedDict):
    """What the primary knows about one node's certificate."""

    node: str
    not_after: float | None
    problem: str
