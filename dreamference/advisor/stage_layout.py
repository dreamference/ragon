"""What each kind of advisor setup runs: the program, the model and the layers of each stage."""

import re
from dataclasses import dataclass
from typing import Final

LAYERS_RE: Final[re.Pattern[str]] = re.compile(r"(\d+)-(\d+)")
EIGHT_BIT: Final[str] = "w8"  # the stage program's name for weights held at 8 bits


@dataclass(frozen=True)
class StageLayout:
    """One stage per machine, in the order in which an answer passes through them.

    Stage 0 takes the questions. Every other stage listens for the one before it. A manifest of None
    refuses every download: this build does not say which files the model is made of.
    """

    program: str
    model: str
    layers: tuple[str, ...]  # "first-last" of each stage
    repo: str
    revision: str
    manifest: str | None
    environment: tuple[tuple[str, str], ...] = ()
    text_only: bool = True  # whether setup switches the machine's desktop off
    drafts: int = 0  # tokens a step with `[features] advisor_drafts` on; 0: this setup cannot draft
    released: bool = False  # whether a release carries the program; else it is one on PATH
    weights: str = ""  # their form with `[features] advisor_8bit_weights` on; "": always 16-bit

    @property
    def stages(self) -> int:
        """How many machines the setup has."""
        return len(self.layers)

    @property
    def split(self) -> str:
        """The layers of every stage as one text, which the machines compare."""
        return "/".join(self.layers)

    @property
    def firsts(self) -> tuple[int, ...]:
        """The first layer of each stage."""
        return tuple(int(LAYERS_RE.fullmatch(each)[1]) for each in self.layers)  # type: ignore[index]

    @property
    def draft_layer(self) -> int:
        """The layer behind the last one, which a checkpoint may have for drafts."""
        return int(LAYERS_RE.fullmatch(self.layers[-1])[2]) + 1  # type: ignore[index]

    def stage_of(self, layer: int) -> int:
        """The stage that runs `layer`; a layer behind the last one counts as the last stage's."""
        return max(stage for stage, first in enumerate(self.firsts) if layer >= first)

    def called(self, stage: int | None) -> str:
        """What a message calls `stage`."""
        return f"{'half' if self.stages == PAIR.stages else 'stage'} {stage}"

    @staticmethod
    def of(stages: int) -> "StageLayout":
        """The layout with that many stages."""
        return MAC_CHAIN if stages == MAC_CHAIN.stages else PAIR


PAIR = StageLayout(
    program="ragon-glm53-pair",
    released=True,
    model="glm-5.3-advisor",
    layers=("0-23", "24-44"),
    repo="nvidia/GLM-5.3-Flash-NVFP4",
    revision="1d00738646cbb0c6d0a9eb403dac5f366f1473a7",
    manifest="93cef40c71a66910ca1ad1bb547b1a922941eaf52bf10336811e33ca9a6dc984",
    drafts=3,  # 16.74 tokens a second against 9.28 without, with the same 120 of 120 answers
    weights=EIGHT_BIT,  # with drafts 22.56 tokens a second against 17.57 at 16 bits; other answers
)
# Three Macs with 64 GB each, behind `[features] advisor_mac_chain`.
MAC_CHAIN = StageLayout(
    program="ragon-mac-stage",
    released=True,
    model="qwen3.8-flash-next-advisor",
    layers=("0-15", "16-31", "32-47"),
    repo="local-inference-lab/Qwen3.8-Flash-Next-NVFP4",
    revision="c7905098299b9db92f4fa6814759be6e609632f7",
    manifest="d0569835fab6199c8011627bab50d10c86f54b020bab2272d5974646fb2573ae",
    environment=(("RAGON_ADVISOR_MAC_CHAIN", "1"),),
    text_only=False,
)
