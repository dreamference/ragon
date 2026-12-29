"""How a node refuses a request that its forced command does not know, and how that is recognised.

The node says it in words and with an exit code. A Windows node whose sshd starts PowerShell answers
with another code: PowerShell ends with 1 for every program that failed. Only the words tell then.
"""

from typing import Final

# How the refusal begins on a node with `ragon-admin` (and on a Mac), and on one with the launcher
# alone (`REFUSAL` in ragon-rs/src/node_pairing.rs). What follows names the operations it knows.
ADMIN_REFUSES: Final[str] = (
    "ragon-admin node serve-job: this key may only ask for Ragon node operations "
)
LAUNCHER_REFUSES: Final[str] = (
    "ragon node serve-job: this key may only ask for Ragon node operations "
)
REFUSED_EXIT: Final[int] = 2
POWERSHELL_FAILED_EXIT: Final[int] = 1


class NodeRefusal:
    """Tells a node's refusal of a request from a failure."""

    @staticmethod
    def said(stderr: str | None) -> bool:
        """Tells whether a line of a node's standard error begins as its refusal does."""
        return any(
            line.startswith((ADMIN_REFUSES, LAUNCHER_REFUSES))
            for line in (stderr or "").splitlines()
        )

    @classmethod
    def answered(cls, code: int, stderr: str | None) -> bool:
        """Tells whether an answer is the node's refusal.

        Args:
            code: The exit code of ssh.
            stderr: What came on standard error. With exit code 1 it has to hold the refusal: any
                other failure may end with 1 too.
        """
        return code == REFUSED_EXIT or (code == POWERSHELL_FAILED_EXIT and cls.said(stderr))
