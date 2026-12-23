"""The real client a PROXY v2 header names (PUBLIC_WEB PW-10)."""

from dataclasses import dataclass


@dataclass(frozen=True)
class ProxyHeader:
    """What a PROXY v2 header tells the node about the real client."""

    source: str
    source_port: int
    destination: str
    destination_port: int


__all__ = ["ProxyHeader"]
