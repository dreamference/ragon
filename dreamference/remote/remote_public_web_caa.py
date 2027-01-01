"""The two CAA records of the public page's name: what they must be, and what is wrong with them.

They name the certificate authority, the HTTP challenge and this node's ACME account, and forbid
wildcards. Without them whoever answers for the name on port 80, the relay box too, could get a
certificate for it. The control plane asks the same of its own name (`remote_public_certificate`).
"""

import re
from typing import Final, NamedTuple

from dreamference.remote.remote_public_web_caa_error import PublicWebCaaError

CAA_ISSUER: Final[str] = "letsencrypt.org"
ISSUE: Final[str] = "issue"
ISSUE_WILD: Final[str] = "issuewild"
# Not a CAA tag: what a name server answers for a name that is a CNAME.
ALIAS: Final[str] = "CNAME"
# The value of an issue or issuewild record (RFC 8659, section 4.2); only space and tab are spaces.
SPACES: Final[str] = " \t"
WORD: Final[str] = r"[A-Za-z0-9]+(?:-+[A-Za-z0-9]+)*"
ISSUER: Final[re.Pattern[str]] = re.compile(rf"(?:{WORD}(?:\.{WORD})*)?")
PARAMETER: Final[re.Pattern[str]] = re.compile(rf"({WORD})[ \t]*=[ \t]*([!-:<-~]*)")


class CaaRecord(NamedTuple):
    """One CAA record (RFC 8659)."""

    flags: int
    tag: str
    value: str

    def meaning(self) -> tuple[int, str, str, tuple[str, ...]]:
        """What the record says: DNS hosts change its spaces and the order of its parameters.

        A value outside the syntax means only itself, so it never equals a right one.
        """
        issuer, _, rest = (part.strip(SPACES) for part in self.value.partition(";"))
        parts = [part.strip(SPACES) for part in rest.split(";")] if rest else []
        pairs = [pair for part in parts if (pair := PARAMETER.fullmatch(part))]
        if not ISSUER.fullmatch(issuer) or len(pairs) != len(parts):
            return self.flags, self.tag.lower(), self.value, ("malformed",)
        meant = tuple(sorted("=".join(pair.groups()) for pair in pairs))
        return self.flags, self.tag.lower(), issuer.lower(), meant


def wanted(account_url: str) -> list[CaaRecord]:
    """The records a name carries so that only this ACME account gets its certificate."""
    value = f"{CAA_ISSUER}; validationmethods=http-01; accounturi={account_url}"
    return [CaaRecord(0, ISSUE, value), CaaRecord(0, ISSUE_WILD, ";")]


def require(name: str, account_url: str, answers: list[list[CaaRecord]]) -> None:
    """Raises `PublicWebCaaError` unless every name server's answer is exactly the two records."""
    records = wanted(account_url)
    right = sorted(record.meaning() for record in records)
    wrong = [answer for answer in answers if sorted(record.meaning() for record in answer) != right]
    if answers and not wrong:
        return
    fault = f"{name} does not have the two CAA records yet."
    if any(wrong):
        fault = f"{name} has other CAA records than these two, and may have no others."
    if any(record.tag == ALIAS for answer in wrong for record in answer):
        fault = (
            f"{name} is an alias (CNAME) and cannot carry CAA records. Give it an address record "
            "(A or AAAA) of the relay box instead, and the two CAA records."
        )
    lines = [f'{name}. CAA {record.flags} {record.tag} "{record.value}"' for record in records]
    raise PublicWebCaaError(fault, lines)


__all__ = ["ALIAS", "CaaRecord", "require", "wanted"]
