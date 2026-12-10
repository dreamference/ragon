"""A certificate the authority issued for this node's key (PUBLIC_WEB row PW3)."""

import dataclasses


@dataclasses.dataclass(frozen=True)
class IssuedCertificate:
    """A certificate the authority issued for this node's key."""

    key_pem: bytes
    chain_pem: bytes
    not_before: int
    not_after: int


__all__ = ["IssuedCertificate"]
