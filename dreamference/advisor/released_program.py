"""The stage program that came with this node's installed release."""

import os
import subprocess
from pathlib import Path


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
        # Imported here: the command line imports this package.
        from dreamference.cli.installed_version import InstalledVersion

        given = os.environ.get("RAGON_INSTALL_DIR", "").strip()  # as install.sh reads it
        folder = Path(given) if given else Path.home() / ".local/share/dreamference/ragon"
        try:
            return str(InstalledVersion().program(folder / "bin" / name))
        except (OSError, ValueError, subprocess.SubprocessError):
            return ""
