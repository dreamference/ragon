"""The check that both boxes of a pair run a node program which answers the Advisor's requests.

The halves ask each other over the pair's ssh (`NodeAdvisorServe`). `ragon-admin` answers; the native
node program of the launcher (`ragon node serve-job`, the Windows node) answers only its own requests
and refuses these. A setup with such a box would download the model and then never be healthy.
"""

import re
import sys
from pathlib import Path
from typing import Final

from dreamference.node.node_pairing import KEY_COMMENT

# The program of a forced command, `<path>ragon[-admin][.exe] node serve-job --key ...`, quoted or not.
SERVED: Final = re.compile(r'(?P<program>[^\\/" ]+?)(?:\.exe)?(?:\\")? node serve-job --key ', re.I)
NATIVE: Final[str] = "ragon"
WINDOWS: Final[str] = "win32"


class NativeNode:
    """Tells a box whose node program does not answer the Advisor's requests."""

    @staticmethod
    def refusal(box: str) -> str:
        """The one sentence setup prints about `box`."""
        return (
            f"{box} cannot be half of an Advisor pair, because its node program (the native Windows "
            "node, or an older Ragon) does not answer the Advisor's requests; nothing was changed"
        )

    @staticmethod
    def here(platform: str = sys.platform) -> bool:
        """Whether this box's own node is the native one, read from the keys it lets in.

        A Windows box that lets no paired key in counts as one: its product node is the native one.
        """
        try:
            lines = Path("~/.ssh/authorized_keys").expanduser().read_text("utf-8").splitlines()
        except OSError:
            lines = []
        found = [SERVED.search(line) for line in lines if line.rstrip().endswith(KEY_COMMENT)]
        programs = {match["program"].lower() for match in found if match}
        return NATIVE in programs or (platform == WINDOWS and not programs)
