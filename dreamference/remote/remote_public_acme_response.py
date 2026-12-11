"""One answer of the certificate authority (PUBLIC_WEB row PW3)."""

import dataclasses


@dataclasses.dataclass(frozen=True)
class AcmeResponse:
    """One answer: status, headers (names in lower case) and body."""

    status: int
    headers: dict[str, str]
    body: bytes


__all__ = ["AcmeResponse"]
