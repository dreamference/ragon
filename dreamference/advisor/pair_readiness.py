"""Whether all stages of the setup can answer a question now, asked by stage 0's front."""

import time
from collections.abc import Callable, Iterable, Sequence
from pathlib import Path
from typing import Final

from dreamference.advisor.http_constants import KEY_FLAG, PEER_FLAG, PEER_PROBE_S, PEERS_FLAG
from dreamference.advisor.installed_stage import InstalledStage
from dreamference.advisor.pair import AdvisorPair
from dreamference.advisor.pair_settings import PairSettings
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
        self._differs = False  # what was seen last; only a front with neither setting uses it

    def look(self) -> None:
        """Learns whether the other half is set up differently; asks for its record only when it is silent."""
        self._differs = not self._hello.answered(PEER_PROBE_S) and bool(
            self._difference(PEER_PROBE_S)
        )

    def known_difference(self) -> str:
        """Why a front with neither drafts nor 8-bit weights takes no question, or "".

        It asks nobody while no difference is known. One that was seen is looked at again, as the other
        half may have been set up anew since. When its record cannot be had, the stage starts and waits.
        """
        if not self._differs:
            return ""
        if self._hello.answered(PEER_PROBE_S):
            self._differs = False
            return ""
        return self._difference(PEER_PROBE_S)

    def _difference(self, timeout: float) -> str:
        """In what the halves of a pair differ, by the other half's record; "" also when it gives none."""
        state = AdvisorState.read(self._stage.root)
        if state.machines:  # the stages of three Macs have neither setting
            return ""
        return PairSettings.difference(state, next(iter(self._others(timeout)), None))

    def refusal(self) -> str:
        """Why no question can be asked now, or "": in the words of `status` when the halves differ.

        Asked by a front with drafts or 8-bit weights for every question, as the other half can be set up
        anew at any time. The stage that will serve it is asked itself, at the port that only halves with
        the same settings share. Its record is looked up only to say why it does not reply. Whatever
        changes after this, the question goes to the same port, so no half that differs ever answers it.
        A front with neither asks `known_difference` instead.
        """
        if self._hello.answered(PEER_PROBE_S):
            return ""
        peer = AdvisorState.read(self._stage.root).peer
        return self._difference(PEER_PROBE_S) or SILENT.format(peer=peer)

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
        """Asks nobody when this stage is not whole; all questions share `PEER_PROBE_S`.

        A next stage that does not reply may be set up differently: `known_difference` then knows it.
        """
        own = self._stage.record()
        if own is None:
            return False
        deadline = time.monotonic() + PEER_PROBE_S
        replies = self._hello.answered(PEER_PROBE_S)
        left = max(deadline - time.monotonic(), 0.0)
        self._differs = not replies and bool(self._difference(left))
        return replies and StageRecord.complete([own, *self._others(left)])
