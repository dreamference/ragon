"""A proven provider identity that gets no session (spec §4.1)."""

from dataclasses import dataclass


@dataclass(frozen=True)
class EnterpriseRefusal:
    """Why a proven provider identity gets no session: a reason code and a sentence to show."""

    code: str
    message: str
