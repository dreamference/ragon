"""What two halves of a pair may be set up with differently: drafts and the form of the weights."""

import re
import subprocess
from collections.abc import Sequence
from typing import Final

from dreamference.advisor.draft_check import DRAFT
from dreamference.advisor.draft_check import SWITCH as DRAFTS_SWITCH
from dreamference.advisor.stage_layout import EIGHT_BIT
from dreamference.advisor.stage_record import StageRecord
from dreamference.advisor.state import AdvisorState

WEIGHTS: Final[str] = "--weights"  # the stage program's option; without it the weights are 16-bit
OFFERED: Final[re.Pattern[str]] = re.compile(rf"{WEIGHTS}\s+\S*\b{EIGHT_BIT}\b")
WEIGHTS_SWITCH: Final[str] = "[features] advisor_8bit_weights"
HELP_S: Final[int] = 30
OLD_PROGRAM: Final[str] = (
    f"8-bit weights are switched on, but the engine program here does not know {WEIGHTS} {EIGHT_BIT}: it is "
    "older than this Ragon. Install the same newer one on both machines. To run with 16-bit weights, "
    f"set {WEIGHTS_SWITCH} = false in the settings file on both machines and run the setup again on both."
)
DIFFER: Final[str] = (
    "This half has {here} and {peer} has {there}, so the pair does not answer. "
    "Set {switch} to the same on both machines and run the setup again on both."
)


class PairSettings:
    """The rules that both settings share, so that neither has one of its own."""

    @staticmethod
    def in_command(stage_argv: Sequence[str]) -> bool:
        """Whether a stage command has drafts or 8-bit weights.

        Such a pair says before a question whether it can be answered, and why not. One with neither
        refuses only when the halves are known to differ.
        """
        return DRAFT in stage_argv or WEIGHTS in stage_argv

    @staticmethod
    def link_port(first: int, state: AdvisorState) -> int:
        """The port of the stage link: each of the four combinations has its own.

        So two halves that differ never connect, whatever each knew of the other before.
        """
        return first + bool(state.draft) + 2 * bool(state.weights)

    @staticmethod
    def drafts(count: int) -> str:
        """What a message says of the drafts."""
        return f"on ({count} tokens a step)" if count else "off"

    @staticmethod
    def weights(form: str) -> str:
        """What a message says of the weights."""
        return "8-bit" if form == EIGHT_BIT else "16-bit"

    @classmethod
    def difference(cls, state: AdvisorState, other: StageRecord | None) -> str:
        """What `status` and a refused question say of two halves that differ, or "".

        Args:
            state: The setup of this half.
            other: What the other half runs; None when that is not known, which is no difference.
        """
        if other is None:
            return ""
        said = []
        if state.draft != other.draft:
            here, there = ("on" if each.draft else "off" for each in (state, other))
            said.append((f"drafts {here}", f"them {there}", DRAFTS_SWITCH))
        if state.weights != other.weights:
            here, there = (f"{cls.weights(each.weights)} weights" for each in (state, other))
            said.append((here, there, WEIGHTS_SWITCH))
        return " ".join(
            DIFFER.format(here=here, there=there, peer=state.peer, switch=switch)
            for here, there, switch in said
        )

    @staticmethod
    def program_offers(program: str, option: re.Pattern[str]) -> bool:
        """Whether the stage program's help names `option`; the help comes before it loads anything."""
        try:
            done = subprocess.run(
                [program, "--help"],
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                errors="replace",
                timeout=HELP_S,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return False
        return option.search(done.stdout) is not None
