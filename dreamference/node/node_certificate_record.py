"""The primary's note about one node's certificate."""

from typing import TypedDict


class NodeCertificateRecord(TypedDict):
    """What the primary knows about one node's certificate."""

    node: str
    not_after: float | None
    list_number: int | None  # of the revocation list last sent to it
    trust: str  # the digest of the authority's certificate and that list, as sent
    problem: str
