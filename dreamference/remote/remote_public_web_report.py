"""What `status`, the admin banner and the notice channel say about the certificate (PUBLIC_WEB row PW3)."""

import dataclasses


@dataclasses.dataclass(frozen=True)
class CertificateReport:
    """What `status`, the admin banner and the notice channel say about the certificate."""

    level: str
    lines: list[str]
    banner: str | None
    notice: str | None
    caa_notice: str | None = None


__all__ = ["CertificateReport"]
