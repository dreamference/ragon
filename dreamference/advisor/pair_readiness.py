"""Whether all stages of the setup can answer a question now, asked by stage 0's front."""

import time
from collections.abc import Callable, Iterable, Sequence
from pathlib import Path

from dreamference.advisor.draft_check import DRAFT, DraftCheck
from dreamference.advisor.http_constants import KEY_FLAG, PEER_FLAG, PEER_PROBE_S, PEERS_FLAG
from dreamference.advisor.installed_stage import InstalledStage
from dreamference.advisor.pair import AdvisorPair
from dreamference.advisor.ssh_peer_status import SshPeerStatus
from dreamference.advisor.stage_answers import StageAnswers
from dreamference.advisor.stage_hello import StageHello
from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.state import AdvisorState
from dreamference.node.node_pairing import NodePairing


class PairReadiness:
    """This box's stage is whole, the next stage replies, and all of them are of one setup.

    The stage link says that the next stage lives; the record of a stage says which one it is, and a
    machine gives it only while its stage serves. Any program that speaks the link replies to the
    link's question, the engine's own link check included.
    """

    def __init__(
        self,
        stage: InstalledStage,
        hello: StageHello,
        others: Callable[[float], Iterable[StageRecord | None]],
    ) -> None:
        """Binds this box's stage, the question to the next one and the records of all others."""
        self._stage = stage
        self._hello = hello
        self._others = others

    @staticmethod
    def drafts_differ(stage_argv: Sequence[str], root: Path) -> str:
        """Why a question cannot be asked now, in the words of `status`; "" unless one half only drafts.

        Asked for every question, as the other half can be set up anew at any time. A half that does not
        answer is no difference: the question goes on, and the stage link says what is wrong.
        """
        state = AdvisorState.read(root)
        if not state.layout().drafts:
            return ""
        asked = PairReadiness.of(stage_argv, root)._others(PEER_PROBE_S)
        draft = int(stage_argv[stage_argv.index(DRAFT) + 1]) if DRAFT in stage_argv else 0
        return DraftCheck.difference(draft, next(iter(asked), None), state.peer)

    @classmethod
    def of(cls, stage_argv: Sequence[str], root: Path) -> "PairReadiness":
        """The checks for the stage command of the setup recorded in `root`."""
        address, key, peers = (
            stage_argv[stage_argv.index(flag) + 1] for flag in (PEER_FLAG, KEY_FLAG, PEERS_FLAG)
        )
        host, _, port = address.rpartition(":")
        state = AdvisorState.read(root)
        # Stage 1 is asked where the questions go too; what stands behind it is looked up.
        near = SshPeerStatus(AdvisorPair(resolve=lambda record: host))
        far = SshPeerStatus(AdvisorPair(lambda record: NodePairing.resolve(record, store=False)))

        def record(name: str, timeout: float) -> StageRecord | None:
            return (near if name == state.others().get(1) else far).record(name, timeout)

        return cls(
            InstalledStage(root, stage_argv[0]),
            StageHello((host, int(port)), Path(key), Path(peers)),
            lambda timeout: StageAnswers.ask(state.others(), record, timeout).values(),
        )

    def ready(self) -> bool:
        """Asks nobody when this stage is not whole; all questions share `PEER_PROBE_S`."""
        own = self._stage.record()
        if own is None:
            return False
        deadline = time.monotonic() + PEER_PROBE_S
        return self._hello.answered(PEER_PROBE_S) and StageRecord.complete(
            [own, *self._others(max(deadline - time.monotonic(), 0.0))]
        )
