"""The check that both boxes of a pair run a node program which answers the Advisor's requests.

The halves ask each other over the pair's ssh (`NodeAdvisorServe`). `ragon-admin` answers. The native
node program of the launcher (`ragon node serve-job`) answers on Windows, once a setup there offers a
half (`WindowsPairFiles`), and refuses otherwise. On a Mac it answers from 0.9.12 on, and an older one
refuses. A setup with a box that refuses would download the model and then never be healthy.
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
MACOS: Final[str] = "darwin"
WINDOWS_LATER: Final[str] = "The Advisor for Windows comes in Ragon 0.9.13."


class NativeNode:
    """Tells a box whose node program does not answer the Advisor's requests."""

    @staticmethod
    def refusal(box: str, platform: str = sys.platform) -> str:
        """What setup prints about `box`; a Windows half that is being set up is told how to go on.

        A Mac is set up with Macs alone, so what refuses it there is an older Ragon.
        """
        if platform == MACOS:
            return (
                f"{box} cannot take part in the Advisor yet, because the Ragon on that Mac is too old: "
                "it does not answer the Advisor's requests. Nothing was fetched or started. Run "
                f"`ragon update` on {box}, and then this setup again"
            )
        hint = (
            "A Windows node answers once [features] advisor_windows_pair is on there and "
            "this setup ran there too: run it there, and then here again"
            if platform == WINDOWS
            else WINDOWS_LATER
        )
        return (
            f"{box} cannot be half of an Advisor pair, because its node program (the native Windows "
            "node, or an older Ragon) does not answer the Advisor's requests; nothing was fetched or "
            f"started. {hint}"
        )

    @staticmethod
    def here(platform: str = sys.platform) -> bool:
        """Whether this box's own node is one that never answers, read from the keys it lets in.

        On Windows it answers: the setup itself makes the offer. On a Mac it is of the release that this
        setup came with.
        """
        if platform in (WINDOWS, MACOS):
            return False
        try:
            lines = Path("~/.ssh/authorized_keys").expanduser().read_text("utf-8").splitlines()
        except OSError:
            lines = []
        found = [SERVED.search(line) for line in lines if line.rstrip().endswith(KEY_COMMENT)]
        programs = {match["program"].lower() for match in found if match}
        return NATIVE in programs
