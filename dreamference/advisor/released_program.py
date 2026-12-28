"""The stage program that came with this node's installed release."""

import os
import subprocess
import sys
from pathlib import Path
from typing import Final

from dreamference.advisor.stage_layout import MAC_CHAIN

MACOS: Final = "darwin"


class ReleasedProgram:
    """Names the one copy that setup, the hash of the build and every start use."""

    @staticmethod
    def path(name: str) -> str:
        """Where the installed release has its program `name`, whether or not it is there.

        Never one found on PATH: that could be of any release, and both halves must run the same build.
        On a node that keeps two versions the update record says which folder counts.

        Args:
            name (str): The program's file name.

        Returns:
            str: The path; "" when the version in use has none or no version may start now.
        """
        if name == MAC_CHAIN.program:
            if sys.platform != MACOS:
                return name  # development builds outside macOS use the program on PATH
            prefix = os.environ.get("RAGON_MAC_PREFIX") or "/usr/local/lib/ragon"
            return str(Path(prefix) / "engine" / "bin" / name)

        # Imported here: the command line imports this package.
        from dreamference.cli.installed_version import InstalledVersion

        given = os.environ.get("RAGON_INSTALL_DIR", "").strip()  # as install.sh reads it
        folder = Path(given) if given else Path.home() / ".local/share/dreamference/ragon"
        try:
            return str(InstalledVersion().program(folder / "bin" / name))
        except (OSError, ValueError, subprocess.SubprocessError):
            return ""
