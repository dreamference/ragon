"""One record of a name server's answer, as `remote_public_web_dns` reads it."""

from typing import NamedTuple


class DnsAnswer(NamedTuple):
    """One record of an answer section: whose, which type, and where its data lies in `message`."""

    owner: str
    kind: int
    message: bytes
    start: int
    end: int


__all__ = ["DnsAnswer"]
