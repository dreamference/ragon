"""A signal ended the setup before it was done."""

import signal
from typing import Final

SIGNAL_EXIT: Final[int] = (
    128  # what a shell reports for a program that a signal ended, plus its number
)


class SetupCutOffError(SystemExit):
    """Ends the program once the setup is undone; no step's own error handling catches it."""

    def __init__(self, number: int) -> None:
        """Keeps which signal it was."""
        super().__init__(SIGNAL_EXIT + number)
        self.number = number

    def __str__(self) -> str:
        """Says it for the person who runs the setup again."""
        return f"it was cut off ({signal.Signals(self.number).name})"
