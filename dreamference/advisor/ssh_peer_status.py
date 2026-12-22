"""Asks the box with half 0, over the pair ssh, whether the pair answers."""

import subprocess
from typing import Final

from dreamference.advisor.pair import AdvisorPair
from dreamference.advisor.ssh_reply import SshReply

STATUS_REQUEST: Final[str] = "advisor-status"  # the node dispatcher's fixed status request
READY: Final[bytes] = b"ready"
TIMEOUT_S: Final[int] = 30
LIMIT: Final[int] = 64


class SshPeerStatus:
    """Half 1 has no front of its own: only half 0 knows whether both halves answer."""

    def __init__(self, pair: AdvisorPair) -> None:
        """Args: pair: The trusted link builder."""
        self.pair = pair

    def ready(self, peer: str) -> bool:
        """Whether `peer`'s front reached this box's stage and calls the pair ready."""
        try:
            argv = self.pair.link_argv(peer)
            _, body = SshReply.read(
                [*argv[:-1], STATUS_REQUEST], limit=LIMIT, timeout=TIMEOUT_S, keep=True
            )
        except (RuntimeError, OSError, subprocess.SubprocessError):
            return False
        return body.strip() == READY
