"""Whether all stages of the setup can answer a question now, asked by stage 0's front."""

import time
from collections.abc import Callable, Iterable, Sequence
from pathlib import Path
from typing import Final

from dreamference.advisor.draft_check import DraftCheck
from dreamference.advisor.http_constants import KEY_FLAG, PEER_FLAG, PEER_PROBE_S, PEERS_FLAG
from dreamference.advisor.installed_stage import InstalledStage
from dreamference.advisor.pair import AdvisorPair
from dreamference.advisor.ssh_peer_status import SshPeerStatus
from dreamference.advisor.stage_answers import StageAnswers
from dreamference.advisor.stage_hello import StageHello
from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.state import AdvisorState
from dreamference.node.node_pairing import NodePairing

SILENT: Final[str] = (
    "The other half on {peer} does not reply on the stage link, so the pair does not answer. "
    "`ragon-admin advisor status` on both machines says more."
)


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

    def refusal(self) -> str:
        """Why no question can be asked now, or "": in the words of `status` when the halves differ in drafts.

        Asked by a front with drafts for every question, as the other half can be set up anew at any
        time. The stage that will serve it is asked itself, at the port that only halves with drafts
        share. Its record is looked up only to say why it does not reply. Whatever changes after this,
        the question goes to the same port, so no half that differs ever answers it. A front without
        drafts does not ask: its stage finds nobody at its own port when the other half has them.
        """
        if self._hello.answered(PEER_PROBE_S):
            return ""
        state = AdvisorState.read(self._stage.root)
        other = next(iter(self._others(PEER_PROBE_S)), None)
        return DraftCheck.difference(state.draft, other, state.peer) or SILENT.format(
            peer=state.peer
        )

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
