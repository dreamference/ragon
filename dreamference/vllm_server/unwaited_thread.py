"""A daemon thread whose start waits for nothing, for code that must go on when memory runs out."""

import _thread
import sys
import threading
import time
import weakref
from collections.abc import Callable
from typing import Final

from dreamference.vllm_server.open_once_gate import OpenOnceGate

# How often join() looks for a thread that ended without a word.
LOOK_S: Final[float] = 0.05


class UnwaitedThread:
    """Runs one function on its own thread, which never keeps the process alive.

    `threading.Thread.start()` waits without a limit until the new thread has reported back. One that
    runs out of memory before that never does, and whoever started it stands still for good. Here
    nobody waits: a thread that dies as it starts is one that has ended.
    """

    def __init__(self, target: Callable[..., None], name: str, args: tuple[object, ...] = ()):
        """Prepares the thread; `name` only tells it apart from others."""
        self.name = name
        self._target = target
        self._args = args
        self._ended = OpenOnceGate()
        # To an object that only the running thread holds. It goes with the thread, however that
        # ends, also before its first statement, where nothing could open the gate.
        self._life: weakref.ref[set[None]] | None = None

    def start(self) -> None:
        """Starts it, once. After an error is_alive() says whether it runs all the same."""
        held: tuple[set[None]] = (set(),)
        self._life = weakref.ref(held[0])
        try:
            _thread.start_new_thread(self._run, held)
        finally:
            del held  # An error keeps this frame, and with it whatever it still names.

    def is_alive(self) -> bool:
        """True from the start until the function has returned or the thread has died."""
        return self._life is not None and self._life() is not None and not self._ended.is_set()

    def join(self, timeout: float) -> None:
        """Waits until it has ended, at most `timeout` seconds."""
        deadline = time.monotonic() + timeout
        while self.is_alive() and (left := deadline - time.monotonic()) > 0:
            self._ended.wait(min(left, LOOK_S))

    def _run(self, _life: set[None]) -> None:
        """The new thread. An error in the function goes to `sys.unraisablehook`."""
        try:
            if trace := threading.gettrace():  # As every other thread, for debuggers and coverage.
                sys.settrace(trace)
            self._target(*self._args)
        finally:
            self._ended.set()
