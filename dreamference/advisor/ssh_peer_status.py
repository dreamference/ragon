"""Asks another machine of the setup, over the pair ssh, what its stage runs or whether all answer."""

import subprocess
import time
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
    """The two requests between the stages.

    Stage 0 asks for the others' records and compares them with its own. The others have no front, so
    they ask stage 0 for the outcome. A record is only ever local, so the questions cannot go round.
    """

    def __init__(self, pair: AdvisorPair) -> None:
        """Args: pair: The trusted link builder."""
        self.pair = pair

    def ready(self, peer: str) -> bool:
        """Whether `peer`'s front calls all stages ready."""
        return self._ask(peer, STATUS_REQUEST, TIMEOUT_S).strip() == READY

    def record(self, peer: str, timeout: float) -> StageRecord | None:
        """What `peer`'s stage runs; None unless its own process serves and its files are whole."""
        return StageRecord.from_json(self._ask(peer, RECORD_REQUEST, timeout))

    def _ask(self, peer: str, request: str, timeout: float) -> bytes:
        """The reply, or nothing: finding the peer and its answer share the `timeout` seconds."""
        deadline = time.monotonic() + timeout
        try:
            argv = [*self.pair.link_argv(peer, timeout)[:-1], request]
            left = max(0.0, deadline - time.monotonic())
            return SshReply.read(argv, limit=LIMIT, timeout=left, keep=True)[1]
        except (RuntimeError, OSError, subprocess.SubprocessError):
            return b""
