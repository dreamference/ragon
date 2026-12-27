"""The agent runners Ragon no longer has, and what is said to someone who still names one.

Ragon 0.9.13 removed the Cline, Continue and OpenHands runners. A saved config file or an
environment variable may still name one, and so may a command typed from memory. Ragon only says
so: the other program, its container, extension and settings files are its owner's and stay as
they are.
"""

import argparse
from typing import Final

REMOVED_RUNNERS: Final[dict[str, str]] = {
    "cline": "Cline",
    "continue": "Continue",
    "openhands": "OpenHands",
}


class RemovedRunners:
    """The notice for a removed runner's name."""

    @staticmethod
    def message(name: str) -> str:
        """Returns the notice for one removed runner.

        Args:
            name: A key of REMOVED_RUNNERS.

        Returns:
            What was removed, what to use, and what is left alone.
        """
        label = REMOVED_RUNNERS[name]
        return (
            f"The {label} runner was removed in Ragon 0.9.13. Ragon's own agent is what runs now "
            f"(`--agent codex`, or no --agent). Ragon leaves {label} and its settings alone; to "
            "keep using it, point it at the model server by hand."
        )

    @classmethod
    def argument(cls, value: str) -> str:
        """Checks what `--agent` was given, as argparse's `type`.

        Args:
            value: The value as typed.

        Returns:
            The same value, for argparse to check against its choices.

        Raises:
            argparse.ArgumentTypeError: The value names a removed runner.
        """
        if value.lower() in REMOVED_RUNNERS:
            raise argparse.ArgumentTypeError(cls.message(value.lower()))
        return value
