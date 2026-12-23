"""The health checks' view of one certificate of the link between primary and nodes."""

from typing import TypedDict


class CertificateStatus(TypedDict):
    """One certificate of this machine, for the health checks."""

    role: str
    state: str
    days_left: int | None
