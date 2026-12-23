"""Whether the pair can answer a question now, asked by half 0's front."""

import time
from collections.abc import Callable, Sequence
from pathlib import Path

from dreamference.advisor.http_constants import KEY_FLAG, PEER_FLAG, PEER_PROBE_S, PEERS_FLAG
from dreamference.advisor.installed_stage import InstalledStage
from dreamference.advisor.pair import AdvisorPair
from dreamference.advisor.ssh_peer_status import SshPeerStatus
from dreamference.advisor.stage_hello import StageHello
from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.state import AdvisorState


class PairReadiness:
    """This box's half is whole, the peer's stage replies, and the two are halves of one pair.

    The stage link says that a stage lives; the peer's record says which one. Any program that speaks
    the link replies to the link's question, the engine's own link check included.
    """

    def __init__(
        self,
        stage: InstalledStage,
        hello: StageHello,
        peer_record: Callable[[float], StageRecord | None],
    ) -> None:
        """Binds this box's half, the question to the peer's stage and the peer's record."""
        self._stage = stage
        self._hello = hello
        self._peer_record = peer_record

    @classmethod
    def of(cls, stage_argv: Sequence[str], root: Path) -> "PairReadiness":
        """The checks for the stage command of the setup recorded in `root`."""
        address, key, peers = (
            stage_argv[stage_argv.index(flag) + 1] for flag in (PEER_FLAG, KEY_FLAG, PEERS_FLAG)
        )
        host, _, port = address.rpartition(":")
        state = AdvisorState.read(root)
        far = SshPeerStatus(AdvisorPair(resolve=lambda record: host))  # where the questions go too
        return cls(
            InstalledStage(root, stage_argv[0]),
            StageHello((host, int(port)), Path(key), Path(peers)),
            lambda timeout: far.record(state.peer_node or state.peer, timeout),
        )

    def ready(self) -> bool:
        """Asks the peer nothing when this half is not whole; both questions share `PEER_PROBE_S`."""
        own = self._stage.record()
        if own is None:
            return False
        deadline = time.monotonic() + PEER_PROBE_S
        return self._hello.answered(PEER_PROBE_S) and own.completes(
            self._peer_record(max(deadline - time.monotonic(), 0.0))
        )
