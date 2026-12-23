"""Asks the other box, over the pair ssh, what its half runs or whether the pair answers."""

import subprocess
from typing import Final

from dreamference.advisor.pair import AdvisorPair
from dreamference.advisor.ssh_reply import SshReply
from dreamference.advisor.stage_record import StageRecord

STATUS_REQUEST: Final[str] = "advisor-status"  # the node dispatcher's fixed status request
RECORD_REQUEST: Final[str] = "advisor-record"  # the same, for one half's record
READY: Final[bytes] = b"ready"
TIMEOUT_S: Final[int] = 30
LIMIT: Final[int] = 1024


class SshPeerStatus:
    """The two requests between the halves.

    Half 0 asks for half 1's record and compares it with its own. Half 1 has no front, so it asks
    half 0 for the outcome. A record is only ever local, so the questions cannot go round.
    """

    def __init__(self, pair: AdvisorPair) -> None:
        """Args: pair: The trusted link builder."""
        self.pair = pair

    def ready(self, peer: str) -> bool:
        """Whether `peer`'s front reached this box's stage and calls the pair ready."""
        return self._ask(peer, STATUS_REQUEST, TIMEOUT_S).strip() == READY

    def record(self, peer: str, timeout: float) -> StageRecord | None:
        """What `peer`'s half runs; None unless its own process serves and its files are whole."""
        return StageRecord.from_json(self._ask(peer, RECORD_REQUEST, timeout))

    def _ask(self, peer: str, request: str, timeout: float) -> bytes:
        try:
            argv = self.pair.link_argv(peer)
            return SshReply.read([*argv[:-1], request], limit=LIMIT, timeout=timeout, keep=True)[1]
        except (RuntimeError, OSError, subprocess.SubprocessError):
            return b""
