"""The signals that end a program, while a setup changes the machine."""

import signal
import threading
from collections.abc import Callable
from types import FrameType
from typing import Any, Final

from dreamference.advisor.setup_cut_off_error import SetupCutOffError

NAMES: Final = ("SIGTERM", "SIGHUP")  # SIGHUP: the session was dropped; Windows has none


class SetupSignals:
    """Turns the first of them into a `SetupCutOffError`, so that the setup is undone.

    By default they end the program at once, with the model server stopped and nothing to start it
    again. From the first one on, or from `hold_off`, they are held off: a dropped session often sends
    both, and the second must not cut the undo off. One that the caller ignores, as `nohup` does, stays
    ignored. The handlers that were there come back at the end.
    """

    def __init__(self) -> None:
        """Changes nothing yet."""
        self._over = False
        self._before: dict[int, Callable[[int, FrameType | None], Any] | int | None] = {}

    def __enter__(self) -> "SetupSignals":
        """Takes the signals over; only a program's main thread can."""
        if threading.current_thread() is threading.main_thread():
            for number in (getattr(signal, name, None) for name in NAMES):
                if number is not None and signal.getsignal(number) is not signal.SIG_IGN:
                    self._before[number] = signal.signal(number, self._cut)
        return self

    def __exit__(self, *_: object) -> None:
        """Puts the handlers back."""
        for number, handler in self._before.items():
            signal.signal(number, signal.SIG_DFL if handler is None else handler)

    def hold_off(self) -> None:
        """From here on a signal changes nothing.

        Not by SIG_IGN: the model server that an undo starts would inherit that and never end.
        """
        self._over = True

    def _cut(self, number: int, _frame: FrameType | None) -> None:
        if not self._over:
            self._over = True
            raise SetupCutOffError(number)
