"""Why a node gave no report."""

from typing import Final

# No connection, or no whole answer in time: the node counts as silent.
UNREACHABLE: Final[str] = "unreachable"
# A certificate was refused by one of the two sides: see `ClusterTls.status`, not the node's power.
REFUSED: Final[str] = "refused"
# The node proved who it is and closed without a word: a refusal, or a node that shuts down.
TURNED_AWAY: Final[str] = "turned-away"
# It answered, and not with a report: an older release.
NOT_A_REPORT: Final[str] = "not-a-report"


class NodeReportError(Exception):
    """A node was asked for its report and gave none.

    Attributes:
        reason: ``UNREACHABLE``, ``REFUSED``, ``TURNED_AWAY`` or ``NOT_A_REPORT``.
    """

    def __init__(self, reason: str) -> None:
        """Keep the reason."""
        super().__init__(reason)
        self.reason = reason
